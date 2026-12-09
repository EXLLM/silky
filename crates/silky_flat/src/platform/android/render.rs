//! 在不显示的 WebView 里跑一遍网页的脚本，取回那时的 HTML（见 `SilkyActivity.renderPage`）。
//! 请求与结果都在 UI 线程上，按请求编号对上

use std::cell::RefCell;
use std::collections::HashMap;

use anyhow::{Result, anyhow};
use futures::channel::oneshot;

use super::platform::java;

type Reply = oneshot::Sender<Result<String>>;

thread_local! {
    static PENDING: RefCell<(i32, HashMap<i32, Reply>)> = RefCell::new((0, HashMap::new()));
}

/// 打开网页、等脚本跑完，交出整个 HTML（evaluateJavascript 的写法：一个 JSON 字符串，由调用方解开）。要在 UI 线程上调用
pub fn render_page(url: &str) -> oneshot::Receiver<Result<String>> {
    let (tx, rx) = oneshot::channel();
    let Some(java) = java() else {
        tx.send(Err(anyhow!("the Android activity is not running"))).ok();
        return rx;
    };
    let id = PENDING.with(|p| {
        let mut p = p.borrow_mut();
        p.0 = p.0.wrapping_add(1).max(1);
        let id = p.0;
        p.1.insert(id, tx);
        id
    });
    java.render_page(id, url);
    rx
}

/// `SilkyNative.onPageRendered`：html 是 evaluateJavascript 交出的 JSON 字符串
pub(crate) fn finish(request_id: i32, html: Option<String>, error: Option<String>) {
    let Some(tx) = PENDING.with(|p| p.borrow_mut().1.remove(&request_id)) else { return };
    let result = match (html, error) {
        (_, Some(error)) => Err(anyhow!("{error}")),
        (Some(json), None) => Ok(json),
        (None, None) => Err(anyhow!("the page returned nothing")),
    };
    tx.send(result).ok();
}
