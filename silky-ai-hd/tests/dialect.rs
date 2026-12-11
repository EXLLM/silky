//! 四种聊天接口（Chat Completions、Responses、Anthropic Messages、Gemini）的流式解码：
//! 经 `SsePump::for_dialect` 解码后，正文、原生工具调用（帧 `call`）与原生记录（帧 `record`）是否按文档格式拆出。

use serde_json::{Value, json};
use stream_pipe::dialect::{Dialect, FrameSplit, Piece};
use stream_pipe::pump::SsePump;
use stream_pipe::spsc::{BytesConsumer, byte_spsc_channel};
use stream_pipe::sse::FeedStatus;

/// 每次喂入的字节数：切在各种位置（包括 JSON 与 UTF-8 字符中间），以覆盖分块边界
const SLICE: usize = 7;

fn drain(c: &mut BytesConsumer) -> Vec<u8> {
    let mut out = Vec::new();
    c.with_readable(|a, b, _| {
        out.extend_from_slice(a);
        out.extend_from_slice(b);
        (a.len() + b.len(), ())
    });
    out
}

/// 按 SLICE 字节一片地喂入，finish 之后把字节环里的全部内容拆成正文与帧。返回 finish 给出的状态。
/// 显示思考（show_reasoning）固定为 false：思考不进正文，但仍会进原生记录。
fn run(dialect: Dialect, record: bool, input: &[u8]) -> (Vec<Piece>, FeedStatus) {
    let (mut p, mut c) = byte_spsc_channel(|| {});
    let mut pump = SsePump::for_dialect(dialect, record, false);
    for chunk in input.chunks(SLICE) {
        pump.feed(&mut p, chunk).expect("feed 不应失败");
    }
    let status = pump.finish(&mut p).expect("finish 不应失败");
    p.publish();
    let text = String::from_utf8(drain(&mut c)).expect("字节环内容应为 UTF-8");
    let mut pieces = Vec::new();
    let mut split = FrameSplit::default();
    split.push(&text, &mut pieces);
    (pieces, status)
}

/// 去掉固定装置首行的 `# source: URL`
fn body(raw: &'static str) -> &'static [u8] {
    raw.split_once('\n').map_or(raw, |(_, rest)| rest).as_bytes()
}

/// 把若干 JSON 文本包成 SSE 的 `data:` 事件
fn sse(events: &[&str]) -> String {
    events.iter().map(|e| format!("data: {e}\n\n")).collect()
}

/// 所有正文拼起来
fn texts(pieces: &[Piece]) -> String {
    pieces
        .iter()
        .filter_map(|p| match p {
            Piece::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect()
}

/// 所有调用：(id, 函数名, 解析后的参数)
fn calls(pieces: &[Piece]) -> Vec<(String, String, Value)> {
    pieces
        .iter()
        .filter_map(|p| match p {
            Piece::Call { id, name, args } => Some((
                id.clone(),
                name.clone(),
                serde_json::from_str(args).expect("调用的参数应为合法 JSON 文本"),
            )),
            _ => None,
        })
        .collect()
}

/// 所有原生记录
fn records(pieces: &[Piece]) -> Vec<Value> {
    pieces
        .iter()
        .filter_map(|p| match p {
            Piece::Record(v) => Some(v.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn anthropic_tool_stream_text_call_and_record() {
    let raw: &'static str = include_str!("../../testdata/llm/anthropic_tool_stream.txt");
    let (pieces, status) = run(Dialect::Anthropic, true, body(raw));
    assert_eq!(status, FeedStatus::Done, "message_stop 应结束流");

    assert_eq!(texts(&pieces), "Okay, let's check the weather for San Francisco, CA:");

    let cs = calls(&pieces);
    assert_eq!(cs.len(), 1);
    assert_eq!(cs[0].0, "toolu_01T1x1fJ34qAmk2tNTrN7Up6");
    assert_eq!(cs[0].1, "get_weather");
    assert_eq!(cs[0].2, json!({"location": "San Francisco, CA"}));

    // 顺序：正文、调用、用量、记录（用量与记录在 message_stop 时才交出）
    assert!(
        matches!(pieces.as_slice(), [Piece::Text(_), Piece::Call { .. }, Piece::Usage(_), Piece::Record(_)]),
        "应为 Text, Call, Usage, Record，实际：{pieces:?}"
    );

    let recs = records(&pieces);
    assert_eq!(recs.len(), 1);
    let content = recs[0]["content"].as_array().expect("记录里应有 content 数组");
    assert_eq!(content.len(), 2);
    assert_eq!(content[0]["type"], "text");
    assert_eq!(content[0]["text"], "Okay, let's check the weather for San Francisco, CA:");
    assert_eq!(content[1]["type"], "tool_use");
    assert_eq!(content[1]["id"], "toolu_01T1x1fJ34qAmk2tNTrN7Up6");
    assert_eq!(content[1]["input"], json!({"location": "San Francisco, CA"}));
}

#[test]
fn anthropic_thinking_stream_hides_reasoning_and_keeps_signature() {
    let raw: &'static str = include_str!("../../testdata/llm/anthropic_thinking_stream.txt");
    let (pieces, status) = run(Dialect::Anthropic, true, body(raw));
    assert_eq!(status, FeedStatus::Done);

    let t = texts(&pieces);
    assert_eq!(t, "The greatest common divisor of 1071 and 462 is **21**.");
    assert!(!t.contains("Euclidean"), "思考内容不应出现在正文中");
    assert!(calls(&pieces).is_empty());

    let recs = records(&pieces);
    assert_eq!(recs.len(), 1);
    let content = recs[0]["content"].as_array().expect("记录里应有 content 数组");
    let thinking = content
        .iter()
        .find(|b| b["type"] == "thinking")
        .expect("记录里应有 thinking 块");
    assert!(
        thinking["signature"].as_str().is_some_and(|s| !s.is_empty()),
        "thinking 块应保留非空 signature"
    );
    assert!(thinking["thinking"].as_str().is_some_and(|s| s.starts_with("I need to find the GCD")));
}

#[test]
fn anthropic_tool_stream_without_record_still_emits_call() {
    let raw: &'static str = include_str!("../../testdata/llm/anthropic_tool_stream.txt");
    let (pieces, status) = run(Dialect::Anthropic, false, body(raw));
    assert_eq!(status, FeedStatus::Done);
    assert!(records(&pieces).is_empty(), "record=false 时不应有记录帧");

    assert_eq!(texts(&pieces), "Okay, let's check the weather for San Francisco, CA:");
    let cs = calls(&pieces);
    assert_eq!(cs.len(), 1);
    assert_eq!(cs[0].0, "toolu_01T1x1fJ34qAmk2tNTrN7Up6");
    assert_eq!(cs[0].1, "get_weather");
    assert_eq!(cs[0].2, json!({"location": "San Francisco, CA"}));
}

#[test]
fn chat_parallel_tool_calls_interleaved_with_reasoning() {
    // id/name 只在各自第一片里给；参数被切成多片，两个调用的片交错到达
    let stream = sse(&[
        r#"{"choices":[{"delta":{"reasoning_content":"Need weather and time."}}]}"#,
        r#"{"choices":[{"delta":{"content":"Checking."}}]}"#,
        r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_a","type":"function","function":{"name":"get_weather","arguments":""}}]}}]}"#,
        r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"loc"}}]}}]}"#,
        r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"id":"call_b","type":"function","function":{"name":"get_time","arguments":"{\"tz\""}}]}}]}"#,
        r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"ation\":\"Paris\"}"}}]}}]}"#,
        r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"function":{"arguments":":\"UTC+1\"}"}}]}}]}"#,
        r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
        "[DONE]",
    ]);
    let (pieces, status) = run(Dialect::Chat, true, stream.as_bytes());
    assert_eq!(status, FeedStatus::Done);

    assert_eq!(texts(&pieces), "Checking.");
    assert!(
        matches!(
            pieces.as_slice(),
            [Piece::Text(_), Piece::Call { .. }, Piece::Call { .. }, Piece::Record(_)]
        ),
        "应为 Text, Call, Call, Record，实际：{pieces:?}"
    );

    // 两个调用按 index 顺序交出，参数拼完整
    let cs = calls(&pieces);
    assert_eq!(cs[0], ("call_a".to_owned(), "get_weather".to_owned(), json!({"location": "Paris"})));
    assert_eq!(cs[1], ("call_b".to_owned(), "get_time".to_owned(), json!({"tz": "UTC+1"})));

    let recs = records(&pieces);
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0]["reasoning_content"], "Need weather and time.");
    let tc = recs[0]["tool_calls"].as_array().expect("记录里应有 tool_calls");
    assert_eq!(tc.len(), 2);
    assert_eq!(tc[0]["id"], "call_a");
    assert_eq!(tc[1]["id"], "call_b");
    assert_eq!(serde_json::from_str::<Value>(tc[0]["function"]["arguments"].as_str().unwrap()).unwrap(), json!({"location": "Paris"}));
    assert_eq!(serde_json::from_str::<Value>(tc[1]["function"]["arguments"].as_str().unwrap()).unwrap(), json!({"tz": "UTC+1"}));
}

#[test]
fn chat_without_tool_calls_and_record_false_yields_no_frames() {
    let stream = sse(&[
        r#"{"choices":[{"delta":{"reasoning_content":"Hmm."}}]}"#,
        r#"{"choices":[{"delta":{"content":"Hi"}}]}"#,
        r#"{"choices":[{"delta":{"content":"!"},"finish_reason":"stop"}]}"#,
        "[DONE]",
    ]);
    let (pieces, status) = run(Dialect::Chat, false, stream.as_bytes());
    assert_eq!(status, FeedStatus::Done);
    assert_eq!(pieces, vec![Piece::Text("Hi!".to_owned())]);
}

#[test]
fn chat_strips_nul_from_text() {
    // 正文里的 NUL 是帧的边界，必须去掉，不能被当成帧
    let stream = sse(&[r#"{"choices":[{"delta":{"content":"a\u0000b"}}]}"#, "[DONE]"]);
    let (pieces, status) = run(Dialect::Chat, true, stream.as_bytes());
    assert_eq!(status, FeedStatus::Done);
    assert_eq!(pieces, vec![Piece::Text("ab".to_owned())]);
}

#[test]
fn gemini_function_call_gets_synthesized_id_and_keeps_signature() {
    // Gemini 文档给的是带注释的 JSON 示例、不是原始 SSE 流，这里按 alt=sse 的事件手写一条。
    // 没有 [DONE]：Gemini 以 finishReason 结束。
    let stream = sse(&[
        r#"{"candidates":[{"content":{"role":"model","parts":[{"text":"Checking AA100."},{"functionCall":{"name":"check_flight","args":{"flight":"AA100"}},"thoughtSignature":"sig"}]},"finishReason":"STOP"}]}"#,
    ]);
    let (pieces, status) = run(Dialect::Gemini, true, stream.as_bytes());
    assert_eq!(status, FeedStatus::Done, "finishReason 之后 finish 应为 Done，而不是 NeedMore");

    assert_eq!(texts(&pieces), "Checking AA100.");

    let cs = calls(&pieces);
    assert_eq!(cs.len(), 1);
    let (id, name, args) = &cs[0];
    assert!(id.starts_with("call_"), "编出来的 id 应以 call_ 开头，实际 {id}");
    assert_eq!(name, "check_flight");
    assert_eq!(args, &json!({"flight": "AA100"}));

    let recs = records(&pieces);
    assert_eq!(recs.len(), 1);
    let parts = recs[0]["parts"].as_array().expect("记录里应有 parts 数组");
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0]["text"], "Checking AA100.");
    assert_eq!(parts[1]["functionCall"]["name"], "check_flight");
    assert_eq!(parts[1]["_id"], json!(id), "functionCall part 的 _id 应等于交给 UI 的调用 id");
    assert_eq!(parts[1]["thoughtSignature"], "sig", "thoughtSignature 应原样保留");
}

#[test]
fn gemini_stream_without_finish_reason_is_truncated() {
    // 没有 finishReason 就读到头：应报 NeedMore（被截断），不能当作 Done
    let stream = sse(&[
        r#"{"candidates":[{"content":{"role":"model","parts":[{"text":"partial"}]}}]}"#,
    ]);
    let (pieces, status) = run(Dialect::Gemini, true, stream.as_bytes());
    assert_eq!(status, FeedStatus::NeedMore);
    assert_eq!(texts(&pieces), "partial");
}

#[test]
fn responses_function_call_from_fixture() {
    // openai_responses_tool_stream.txt 不是 SSE 格式：每行是一个裸 JSON 对象，没有 `data:` 前缀，
    // 也没有 response.completed 事件。这里把每行包成一个 `data:` 事件，并在末尾补上 response.completed。
    let raw: &'static str = include_str!("../../testdata/llm/openai_responses_tool_stream.txt");
    let mut stream = String::new();
    let lines = raw.split_once('\n').map_or(raw, |(_, rest)| rest);
    for line in lines.lines().filter(|l| !l.trim().is_empty()) {
        stream.push_str("data: ");
        stream.push_str(line);
        stream.push_str("\n\n");
    }
    stream.push_str("data: {\"type\":\"response.completed\"}\n\n");

    let (pieces, status) = run(Dialect::Responses, true, stream.as_bytes());
    assert_eq!(status, FeedStatus::Done);

    let cs = calls(&pieces);
    assert_eq!(cs.len(), 1);
    assert_eq!(cs[0].0, "call_1234xyz", "调用 id 应取 item.call_id");
    assert_eq!(cs[0].1, "get_weather");
    assert_eq!(cs[0].2, json!({"location": "Paris, France"}));

    let recs = records(&pieces);
    assert_eq!(recs.len(), 1);
    let output = recs[0]["output"].as_array().expect("记录里应有 output 数组");
    let fc = output
        .iter()
        .find(|i| i["type"] == "function_call")
        .expect("output 里应有 function_call 条目");
    assert_eq!(fc["call_id"], "call_1234xyz");
    assert_eq!(fc["name"], "get_weather");
}

#[test]
fn frame_split_reassembles_frame_across_pushes() {
    let mut out = Vec::new();
    let mut split = FrameSplit::default();
    // 帧 `\0{"call":{...}}\0` 被切成三段；帧前、帧后的正文保持顺序
    split.push("前文 \0{\"call\":{\"id\":", &mut out);
    split.push("\"c1\",\"name\":\"f\",\"args\":\"{}\"}}", &mut out);
    split.push("\0 后文", &mut out);
    split.push("，续", &mut out);

    assert_eq!(texts(&out), "前文  后文，续");
    assert_eq!(
        calls(&out),
        vec![("c1".to_owned(), "f".to_owned(), json!({}))]
    );
    assert!(matches!(out.first(), Some(Piece::Text(t)) if t == "前文 "));
    assert!(matches!(out.get(1), Some(Piece::Call { .. })));
    assert!(matches!(out.get(2), Some(Piece::Text(t)) if t == " 后文，续"));
    assert_eq!(out.len(), 3);
}

#[test]
fn anthropic_error_event_is_reported() {
    let input: &[u8] = b"event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\n\n";
    let (mut p, _c) = byte_spsc_channel(|| {});
    let mut pump = SsePump::for_dialect(Dialect::Anthropic, true, false);
    let mut err = None;
    for chunk in input.chunks(SLICE) {
        if let Err(e) = pump.feed(&mut p, chunk) {
            err = Some(e);
            break;
        }
    }
    if err.is_none() {
        err = pump.finish(&mut p).err();
    }
    let err = err.expect("业务错误事件应经 feed 或 finish 报错");
    assert!(err.to_string().contains("Overloaded"), "错误信息应包含 Overloaded，实际：{err}");
}

#[test]
fn openrouter_reasoning_details_fragments_merge_into_record() {
    // 同一个 index 的 text / data 分片拼到一条上；reasoning 字符串照常走思考通道；
    // 非数组的 reasoning_details 被忽略，不让整条流失败
    let stream = sse(&[
        r#"{"choices":[{"delta":{"reasoning":"Let me think.","reasoning_details":[{"type":"reasoning.text","text":"Let me ","signature":null,"id":"r1","format":"anthropic-claude-v1","index":0}]}}]}"#,
        r#"{"choices":[{"delta":{"reasoning_details":[{"type":"reasoning.text","text":"think.","index":0}]}}]}"#,
        r#"{"choices":[{"delta":{"reasoning_details":[{"type":"reasoning.encrypted","data":"AB","index":1}]}}]}"#,
        r#"{"choices":[{"delta":{"reasoning_details":[{"type":"reasoning.encrypted","data":"CD","index":1}]}}]}"#,
        r#"{"choices":[{"delta":{"reasoning_details":"oops"}}]}"#,
        r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_a","type":"function","function":{"name":"get_weather","arguments":"{\"city\":\"Boston\"}"}}]}}]}"#,
        r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
        "[DONE]",
    ]);
    let (pieces, status) = run(Dialect::Chat, true, stream.as_bytes());
    assert_eq!(status, FeedStatus::Done);
    assert_eq!(texts(&pieces), "");
    assert_eq!(calls(&pieces), vec![("call_a".to_owned(), "get_weather".to_owned(), json!({"city": "Boston"}))]);

    let recs = records(&pieces);
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0]["reasoning_content"], "Let me think.");
    assert_eq!(
        recs[0]["reasoning_details"],
        json!([
            { "type": "reasoning.text", "text": "Let me think.", "signature": null, "id": "r1", "format": "anthropic-claude-v1", "index": 0 },
            { "type": "reasoning.encrypted", "data": "ABCD", "index": 1 }
        ])
    );
}

#[test]
fn chat_without_record_keeps_no_reasoning_details() {
    let stream = sse(&[
        r#"{"choices":[{"delta":{"content":"Hi","reasoning_details":[{"type":"reasoning.text","text":"x","index":0}]}}]}"#,
        "[DONE]",
    ]);
    let (pieces, _) = run(Dialect::Chat, false, stream.as_bytes());
    assert_eq!(pieces, vec![Piece::Text("Hi".to_owned())]);
}

#[test]
fn mistral_thinking_chunks_in_content_array() {
    // 文档的分块形式：思考中 content 是 thinking 块的数组，切换时同一片里是收尾的 thinking 块加第一个 text 块，之后是字符串
    let stream = sse(&[
        r#"{"choices":[{"delta":{"content":[{"type":"thinking","thinking":[{"type":"text","text":"Hmm. "}],"closed":false}]}}]}"#,
        r#"{"choices":[{"delta":{"content":[{"type":"thinking","thinking":[{"type":"text","text":"22."}],"closed":true},{"type":"text","text":"John is "}]}}]}"#,
        r#"{"choices":[{"delta":{"content":"22 years old."}}]}"#,
        r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#,
        "[DONE]",
    ]);
    let (pieces, status) = run(Dialect::Chat, true, stream.as_bytes());
    assert_eq!(status, FeedStatus::Done);
    assert_eq!(texts(&pieces), "John is 22 years old.");
    let recs = records(&pieces);
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0]["reasoning_content"], "Hmm. 22.");
}

#[test]
fn mistral_tool_call_from_doc_example_decodes() {
    // testdata 里是文档的非流式输出（id 为 9 位字母数字）：把它的 tool_calls 当成一片流式分片
    let raw: &'static str = include_str!("../../testdata/llm/mistral_tool_call_response.txt");
    let resp: Value = serde_json::from_slice(body(raw)).unwrap();
    let tool_calls = resp["choices"][0]["message"]["tool_calls"].clone();
    let stream = sse(&[
        &json!({ "choices": [{ "delta": { "content": "", "tool_calls": tool_calls } }] }).to_string(),
        r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
        "[DONE]",
    ]);
    let (pieces, status) = run(Dialect::Chat, true, stream.as_bytes());
    assert_eq!(status, FeedStatus::Done);
    assert_eq!(
        calls(&pieces),
        vec![("D681PevKs".to_owned(), "retrieve_payment_status".to_owned(), json!({"transaction_id": "T1001"}))]
    );
}

#[test]
fn chat_null_string_id_is_not_taken_as_id() {
    // 字符串 "null" 不是 id（Mistral 拒绝它）：给一个编出来的 id，它与别的调用不撞
    let stream = sse(&[
        r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"null","type":"function","function":{"name":"f","arguments":"{}"}}]}}]}"#,
        "[DONE]",
    ]);
    let (pieces, _) = run(Dialect::Chat, true, stream.as_bytes());
    let cs = calls(&pieces);
    assert_eq!(cs.len(), 1);
    assert_ne!(cs[0].0, "null");
    assert!(!cs[0].0.is_empty());
}

/// 所有用量帧
fn usages(pieces: &[Piece]) -> Vec<stream_pipe::dialect::Tokens> {
    pieces.iter().filter_map(|p| if let Piece::Usage(t) = p { Some(*t) } else { None }).collect()
}

/// 四种接口报的用量都换成同一种写法，在流结束时交出一帧：输入含缓存，输出含思考
#[test]
fn usage_comes_out_as_one_frame_per_reply() {
    use stream_pipe::dialect::Tokens;
    let chat = sse(&[
        r#"{"choices":[{"delta":{"content":"hi"}}]}"#,
        r#"{"choices":[],"usage":{"prompt_tokens":120,"completion_tokens":7,"prompt_tokens_details":{"cached_tokens":100}}}"#,
        "[DONE]",
    ]);
    let (p, _) = run(Dialect::Chat, false, chat.as_bytes());
    assert_eq!(texts(&p), "hi");
    assert_eq!(usages(&p), [Tokens { input: 120, output: 7, cached: 100 }]);

    let anthropic = sse(&[
        r#"{"type":"message_start","message":{"usage":{"input_tokens":20,"cache_read_input_tokens":80,"output_tokens":1}}}"#,
        r#"{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#,
        r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"ok"}}"#,
        r#"{"type":"content_block_stop","index":0}"#,
        r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":15}}"#,
        r#"{"type":"message_stop"}"#,
    ]);
    let (p, _) = run(Dialect::Anthropic, false, anthropic.as_bytes());
    assert_eq!(usages(&p), [Tokens { input: 100, output: 15, cached: 80 }]);

    let gemini = sse(&[
        r#"{"candidates":[{"content":{"parts":[{"text":"a"}]}}],"usageMetadata":{"promptTokenCount":9,"candidatesTokenCount":1}}"#,
        r#"{"candidates":[{"content":{"parts":[{"text":"b"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":9,"candidatesTokenCount":4,"thoughtsTokenCount":6}}"#,
    ]);
    let (p, _) = run(Dialect::Gemini, false, gemini.as_bytes());
    assert_eq!(usages(&p), [Tokens { input: 9, output: 10, cached: 0 }]);

    let responses = sse(&[
        r#"{"type":"response.output_text.delta","delta":"x"}"#,
        r#"{"type":"response.completed","response":{"usage":{"input_tokens":50,"output_tokens":5,"input_tokens_details":{"cached_tokens":10}}}}"#,
    ]);
    let (p, _) = run(Dialect::Responses, false, responses.as_bytes());
    assert_eq!(usages(&p), [Tokens { input: 50, output: 5, cached: 10 }]);

    // 不报用量的接口：没有这一帧
    let (p, _) = run(Dialect::Chat, false, sse(&[r#"{"choices":[{"delta":{"content":"z"}}]}"#, "[DONE]"]).as_bytes());
    assert!(usages(&p).is_empty());
}
