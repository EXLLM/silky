//! 子代理：主 AI 用 task 派出去的一项任务（驱动它的循环在 view/chat/turn.rs 的 start_task）。
//! 它的回复不走流式、不显示，整段拿回来以后认出工具调用：那套接口支持原生调用（Endpoint::native）时，工具随请求发出，
//! 调用在回复的原生记录里，结果以 tool 消息交回；否则与主 AI 同一种标记写法，由 split 在这里认出。

use crate::text::markdown::strip_think;

/// 子代理最多来回几步（一步是一次请求加上它写的那些调用）：模型原地打转时每一步都是一次请求
pub(crate) const MAX_STEPS: u32 = 40;
/// 上下文快满了或者到了最后一步时交给它的话
pub(crate) const WRAP_UP: &str = "上下文快满了或步数快用完了：不要再调用工具，现在就按要求写汇报，没做完的写明还差什么。";
/// 一步里最多执行几个调用，多写的不执行，告诉它
pub(crate) const MAX_CALLS: usize = 8;

/// 把子代理的一段回复拆成正文与工具调用（标记里夹着的内容）。没写完的标记算正文
pub(crate) fn split(reply: &str, start: &str, end: &str) -> (String, Vec<String>) {
    let reply = strip_think(reply);
    let (mut text, mut calls) = (String::new(), Vec::new());
    let mut rest: &str = &reply;
    while let Some(i) = rest.find(start) {
        let after = &rest[i + start.len()..];
        let Some(j) = after.find(end) else { break };
        text.push_str(&rest[..i]);
        calls.push(after[..j].trim().to_owned());
        rest = &after[j + end.len()..];
    }
    text.push_str(rest);
    (text.trim().to_owned(), calls)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_calls_from_text() {
        let (text, calls) = split("<think>想想</think>先看看。<a>read {\"file_path\": \"a\"}</a>\n再搜。<a>grep {\"pattern\": \"x\"}</a>", "<a>", "</a>");
        assert_eq!(text, "先看看。\n再搜。");
        assert_eq!(calls, ["read {\"file_path\": \"a\"}", "grep {\"pattern\": \"x\"}"]);
        let (text, calls) = split("汇报：都好。<a>read 没写完", "<a>", "</a>");
        assert_eq!(text, "汇报：都好。<a>read 没写完");
        assert!(calls.is_empty());
    }
}
