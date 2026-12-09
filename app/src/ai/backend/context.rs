//! 上下文的整理：预设的提示词插进对话记录，超出上限时折起较早的工具结果、裁掉最旧的消息。

use std::borrow::Cow;

use serde_json::{json, Value};

use crate::ai::preset::{Layout, PromptMsg};
use crate::ai::tools::is_note;
use crate::text::message::Role;

use super::*;

/// 预设排好的提示词放进请求：head 在对话记录前（from 是对话记录前面那段 system 之后的位置），tail 在最后，
/// inject 插进对话记录，后面还剩 depth 条消息；不插在工具调用和它的结果之间。
/// 插进去的和旁边同一方的纯文字消息并成一条：有的接口拒绝同一方连着的消息
pub(super) fn place_layout(values: &mut Vec<Value>, from: usize, layout: &Layout) {
    if layout.is_empty() {
        return;
    }
    let msg = |m: &PromptMsg| json!({ "role": preset_role(m.role), "content": m.text });
    let history: Vec<Value> = values.split_off(from);
    let n = history.len();
    let mut inject: Vec<(usize, i32, &PromptMsg)> = layout
        .inject
        .iter()
        .map(|(depth, order, m)| {
            let mut at = n.saturating_sub(*depth as usize);
            while at < n && history[at]["role"] == "tool" {
                at += 1;
            }
            (at, *order, m)
        })
        .collect();
    inject.sort_by_key(|(at, order, _)| (*at, *order));
    // (消息, 是不是预设加的)
    let mut out: Vec<(Value, bool)> = layout.head.iter().map(|m| (msg(m), true)).collect();
    let mut k = 0;
    for (i, h) in history.into_iter().enumerate() {
        while k < inject.len() && inject[k].0 == i {
            out.push((msg(inject[k].2), true));
            k += 1;
        }
        out.push((h, false));
    }
    out.extend(inject[k..].iter().map(|(_, _, m)| (msg(m), true)));
    out.extend(layout.tail.iter().map(|m| (msg(m), true)));
    let plain = |v: &Value| v["content"].is_string() && v.get("tool_calls").is_none() && v.get("_native").is_none();
    let mut last_added = false;
    for (v, added) in out {
        let after_head = values.len() > from;
        if let Some(last) = values.last_mut().filter(|_| after_head && (added || last_added)) {
            if last["role"] == v["role"] && v["role"] != "system" && plain(last) && plain(&v) {
                let joined = format!("{}\n\n{}", last["content"].as_str().unwrap_or_default(), v["content"].as_str().unwrap_or_default());
                last["content"] = Value::String(joined);
                last_added = true;
                continue;
            }
        }
        values.push(v);
        last_added = added;
    }
}

pub(super) fn role_str(r: Role) -> &'static str {
    match r {
        Role::User => "user",
        Role::Assistant => "assistant",
    }
}

/// 最后几条消息里的工具结果不折：AI 正要看
pub(super) const FOLD_KEEP: usize = 2;

/// 折起来的工具结果：只留第一行（哪个工具、成没成）
pub(super) fn folded(text: &str) -> String {
    let head = crate::ai::agent::one_line(text.lines().next().unwrap_or_default(), 200);
    format!("{head}\n（较早的结果，原文 {} 字已省略；还要用时重新调用）", text.chars().count())
}

/// 上下文超出 max 时从前往后把能折的折起来，直到装得下。items：每条的原长与折起来的长度（不能折的为 None）。
/// 折到哪儿按 max/4 一档一档地取：对话往后长时前面这些消息多半不变，服务端的前缀缓存接着能用
/// （每次丢一点最旧的，请求的开头次次不同，缓存次次落空）。返回每条折不折
pub(super) fn fold_marks(items: &[(usize, Option<usize>)], max: usize) -> Vec<bool> {
    let total: usize = items.iter().map(|i| i.0).sum();
    let step = (max / 4).max(1);
    let foldable = |raw: usize, short: Option<usize>| short.is_some_and(|s| s < raw);
    let mut upto = 0;
    while total > max && upto < total {
        upto += step;
        let (mut off, mut size) = (0, 0);
        for &(raw, short) in items {
            size += if off < upto && foldable(raw, short) { short.unwrap_or(raw) } else { raw };
            off += raw;
        }
        if size <= max {
            break;
        }
    }
    let mut off = 0;
    items
        .iter()
        .map(|&(raw, short)| {
            let fold = off < upto && foldable(raw, short);
            off += raw;
            fold
        })
        .collect()
}

/// 超出预算时较早的工具结果（程序的通知）折成一行：一次 read 就能有几十 KB，只按条丢最旧的，
/// 几次之后对方交代的事先被丢掉了
pub(super) fn fold_context(history: &[CtxMsg], max: usize) -> Cow<'_, [CtxMsg]> {
    if history.iter().map(|m| m.text.len()).sum::<usize>() <= max {
        return Cow::Borrowed(history);
    }
    let n = history.len();
    let short: Vec<Option<String>> =
        history.iter().enumerate().map(|(i, m)| (i + FOLD_KEEP < n && m.role == Role::User && is_note(&m.text)).then(|| folded(&m.text))).collect();
    let items: Vec<(usize, Option<usize>)> = history.iter().zip(&short).map(|(m, s)| (m.text.len(), s.as_ref().map(String::len))).collect();
    let marks = fold_marks(&items, max);
    Cow::Owned(
        history
            .iter()
            .zip(short)
            .zip(marks)
            .map(|((m, s), fold)| match s {
                Some(text) if fold => CtxMsg { text, ..m.clone() },
                _ => m.clone(),
            })
            .collect(),
    )
}

/// 子代理的上下文（JSON 消息）照样折：第一条是提示词，第二条是交给它的任务，都不折。
/// 原生调用时工具结果是 tool 消息（折起来时留着 tool_call_id 与 name，接口靠它们和调用配对）；参数也算进长度
pub(crate) fn fold_values(msgs: &[Value], max: usize) -> (Vec<Value>, bool) {
    let size = |m: &Value| {
        let args: usize = m["tool_calls"].as_array().map_or(0, |l| l.iter().map(|c| c["function"]["arguments"].as_str().unwrap_or_default().len()).sum());
        m["content"].as_str().unwrap_or_default().len() + args
    };
    let n = msgs.len();
    let short: Vec<Option<String>> = msgs
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let t = m["content"].as_str().unwrap_or_default();
            (i >= 2 && i + FOLD_KEEP < n && matches!(m["role"].as_str(), Some("user" | "tool")) && is_note(t)).then(|| folded(t))
        })
        .collect();
    let items: Vec<(usize, Option<usize>)> = msgs.iter().zip(&short).map(|(m, s)| (size(m), s.as_ref().map(String::len))).collect();
    let marks = fold_marks(&items, max);
    let out: Vec<Value> = msgs
        .iter()
        .zip(short)
        .zip(marks)
        .map(|((m, s), fold)| match s {
            Some(t) if fold => {
                let mut v = m.clone();
                v["content"] = json!(t);
                v
            }
            _ => m.clone(),
        })
        .collect();
    let full = out.iter().map(size).sum::<usize>() > max;
    (out, full)
}

/// 从最新一条往前保留不超过 max_bytes 的消息（至少保留最后一条）。对方交代这件事的那条消息
/// （最后一条不是通知的用户消息）被裁掉时单独留下，放在最前面
pub(super) fn trim_context(history: &[CtxMsg], max_bytes: usize) -> (Option<&CtxMsg>, &[CtxMsg]) {
    let mut total = 0usize;
    let mut start = history.len();
    while start > 0 {
        let len = history[start - 1].text.len();
        if start < history.len() && total + len > max_bytes {
            break;
        }
        total += len;
        start -= 1;
    }
    // 以用户消息开头：部分服务端拒绝 assistant 打头的对话
    while start + 1 < history.len() && history[start].role != Role::User {
        start += 1;
    }
    let task = history[..start].iter().rev().find(|m| m.role == Role::User && !is_note(&m.text));
    let task = task.filter(|_| !history[start..].iter().any(|m| m.role == Role::User && !is_note(&m.text)));
    (task, &history[start..])
}

/// 同一方连着的几条并成一条：一次回复发了多条消息、通知后面紧跟新消息、上一条提问失败后又问了一条，
/// 都会连着。有的接口（如 deepseek-reasoner）拒绝这样的上下文，整个请求 400
pub(super) fn merge_runs<'a>((task, msgs): (Option<&'a CtxMsg>, &'a [CtxMsg])) -> Vec<Cow<'a, CtxMsg>> {
    let mut out: Vec<Cow<'a, CtxMsg>> = Vec::with_capacity(msgs.len() + 1);
    // 回复的原生记录（正文为空）只在走原生调用时有用
    for m in task.into_iter().chain(msgs).filter(|m| !(m.text.is_empty() && m.native.is_some())) {
        match out.last_mut() {
            Some(last) if last.role == m.role => {
                let last = last.to_mut();
                last.text.push('\n');
                last.text.push_str(&m.text);
                last.media.extend(m.media.iter().cloned());
            }
            _ => out.push(Cow::Borrowed(m)),
        }
    }
    out
}
