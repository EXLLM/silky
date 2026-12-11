//! 联网搜索服务：Tavily、Brave Search、Serper（Google）、SearXNG（自建，可不要 Key）。
//! 请求与聊天共用同一个网络线程与连接池（见 client.rs 的 `NetClient::search`）：同一搜索服务的 TLS 连接保持复用，
//! 第二次起省掉握手；响应体在网络线程里直接从接收缓冲区解析（`serde_json::from_slice`，借用而不复制字符串），
//! UI 线程只拿到整理好的几条结果。

use std::time::Duration;

use anyhow::{anyhow, bail};
use bytes::Bytes;
use http::{HeaderName, HeaderValue, Method, header};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    client::{HttpJob, Wire},
    net::{ApiKey, NetTarget, url_encode},
};

/// 单条摘要最多保留的字符数：塞进上下文的是摘要，不是网页全文
const MAX_SNIPPET_CHARS: usize = 400;
/// 搜索请求的总时限：搜索只是回答前的准备，慢了宁可不用
pub const SEARCH_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SearchProvider {
    Tavily,
    Brave,
    Serper,
    SearXng,
}

impl SearchProvider {
    pub const ALL: [Self; 4] = [Self::Tavily, Self::Brave, Self::Serper, Self::SearXng];

    /// 默认接口地址；SearXNG 没有公共默认值，必须自己填
    pub fn default_endpoint(self) -> &'static str {
        match self {
            Self::Tavily => "https://api.tavily.com/search",
            Self::Brave => "https://api.search.brave.com/res/v1/web/search",
            Self::Serper => "https://google.serper.dev/search",
            Self::SearXng => "",
        }
    }

    pub fn needs_key(self) -> bool {
        !matches!(self, Self::SearXng)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

/// 组装一次搜索请求。endpoint 为空时用服务商的默认地址；SearXNG 填实例根地址即可（自动补 `/search`）
pub fn search_job(
    provider: SearchProvider,
    endpoint: &str,
    key: &str,
    query: &str,
    count: usize,
    wire: Wire,
) -> anyhow::Result<HttpJob> {
    let query = query.trim();
    if query.is_empty() {
        bail!("搜索内容为空");
    }
    let url = match endpoint.trim() {
        "" if provider == SearchProvider::SearXng => bail!("SearXNG 需要填写实例地址"),
        "" => provider.default_endpoint(),
        u => u,
    };
    let (target, mut path) = NetTarget::endpoint(url)?;
    let key = key.trim();
    let api_key = if key.is_empty() {
        if provider.needs_key() {
            bail!("还没有填写搜索服务的 API Key");
        }
        None
    } else {
        Some(ApiKey::new(key)?)
    };
    let count = count.clamp(1, 10);
    let json_hdr = (header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    let accept = (header::ACCEPT, HeaderValue::from_static("application/json"));
    let mut headers: Vec<(HeaderName, HeaderValue)> = vec![accept];
    let (method, body) = match provider {
        SearchProvider::Tavily => {
            headers.push(json_hdr);
            if let Some(k) = &api_key {
                headers.push((header::AUTHORIZATION, k.bearer()?));
            }
            let body = json!({ "query": query, "max_results": count, "search_depth": "basic", "include_answer": false });
            (Method::POST, Some(body))
        }
        SearchProvider::Serper => {
            headers.push(json_hdr);
            if let Some(k) = &api_key {
                headers.push((HeaderName::from_static("x-api-key"), k.header_value("")?));
            }
            (Method::POST, Some(json!({ "q": query, "num": count })))
        }
        SearchProvider::Brave => {
            if let Some(k) = &api_key {
                headers.push((HeaderName::from_static("x-subscription-token"), k.header_value("")?));
            }
            append_query(&mut path, &[("q", query), ("count", &count.to_string())]);
            (Method::GET, None)
        }
        SearchProvider::SearXng => {
            if !path.trim_end_matches('/').ends_with("/search") && !path.contains('?') {
                path = format!("{}/search", path.trim_end_matches('/'));
            }
            if let Some(k) = &api_key {
                headers.push((header::AUTHORIZATION, k.bearer()?));
            }
            append_query(&mut path, &[("q", query), ("format", "json")]);
            (Method::GET, None)
        }
    };
    let body = body.map(|b| Bytes::from(serde_json::to_vec(&b).expect("JSON 序列化不会失败")));
    let wire = if target.tls { wire } else { Wire::H1 };
    Ok(HttpJob { target, wire, method, path, headers, body, timeout: SEARCH_TIMEOUT, max_body: crate::net::MAX_PLAIN_BODY })
}

fn append_query(path: &mut String, params: &[(&str, &str)]) {
    for (k, v) in params {
        path.push(if path.contains('?') { '&' } else { '?' });
        path.push_str(k);
        path.push('=');
        path.push_str(&url_encode(v));
    }
}

/// `<` 之后的文字是不是一个标签：紧跟字母、`/` 或 `!`，后面也有收尾的 `>`
fn is_tag_start(rest: &str) -> bool {
    rest.starts_with(|c: char| c.is_ascii_alphabetic() || c == '/' || c == '!') && rest.contains('>')
}

/// 摘要里的 HTML 标签（Brave 用 `<strong>` 标出命中词）去掉、常见实体解码，压成一行并截断。
/// 实体在同一遍扫描里解码：原实现先去标签、再逐个 `replace`，先换掉的 `&amp;` 会让 `&amp;lt;` 在下一轮
/// 又被解成 `<`（多解了一层），每条摘要还要多分配 6 个字符串
fn clean_snippet(s: &str) -> String {
    const ENTITIES: [(&str, char); 6] =
        [("&amp;", '&'), ("&lt;", '<'), ("&gt;", '>'), ("&quot;", '"'), ("&#39;", '\''), ("&nbsp;", ' ')];
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    let mut chars = s.char_indices();
    while let Some((i, c)) = chars.next() {
        let c = match c {
            // 纯文本摘要里的 `a < b` 不是标签：当成标签的话，后面整段都被吞掉
            '<' if !in_tag && is_tag_start(&s[i + 1..]) => {
                in_tag = true;
                continue;
            }
            '>' if in_tag => {
                in_tag = false;
                continue;
            }
            _ if in_tag => continue,
            // 解出来的 `<` 是正文，不再当作标签的开头
            '&' => match ENTITIES.iter().find(|(e, _)| s[i..].starts_with(e)) {
                Some(&(e, d)) => {
                    // 实体全是 ASCII：字节数即字符数
                    chars.nth(e.len() - 2);
                    d
                }
                None => '&',
            },
            c => c,
        };
        if c.is_control() || c.is_whitespace() {
            if !out.ends_with(' ') && !out.is_empty() {
                out.push(' ');
            }
        } else {
            out.push(c);
        }
    }
    let out = out.trim_end();
    match out.char_indices().nth(MAX_SNIPPET_CHARS) {
        Some((i, _)) => format!("{}…", &out[..i]),
        None => out.to_owned(),
    }
}

/// 各家结果条目的字段名不同，按顺序取第一个存在的
#[derive(Deserialize)]
struct RawHit<'a> {
    #[serde(borrow, default)]
    title: Option<std::borrow::Cow<'a, str>>,
    #[serde(borrow, default)]
    url: Option<std::borrow::Cow<'a, str>>,
    #[serde(borrow, default)]
    link: Option<std::borrow::Cow<'a, str>>,
    #[serde(borrow, default)]
    content: Option<std::borrow::Cow<'a, str>>,
    #[serde(borrow, default)]
    description: Option<std::borrow::Cow<'a, str>>,
    #[serde(borrow, default)]
    snippet: Option<std::borrow::Cow<'a, str>>,
}

/// 解析搜索结果，最多 count 条
pub fn parse_hits(provider: SearchProvider, body: &[u8], count: usize) -> anyhow::Result<Vec<SearchHit>> {
    let v: Value = serde_json::from_slice(body).map_err(|e| {
        let preview = String::from_utf8_lossy(&body[..body.len().min(160)]).into_owned();
        anyhow!("搜索结果不是合法 JSON（{e}）：{preview}")
    })?;
    let list = match provider {
        SearchProvider::Tavily | SearchProvider::SearXng => v.get("results"),
        SearchProvider::Brave => v.get("web").and_then(|w| w.get("results")),
        SearchProvider::Serper => v.get("organic"),
    }
    .and_then(Value::as_array)
    .ok_or_else(|| anyhow!("搜索结果里没有结果列表"))?;
    let mut out = Vec::with_capacity(count.min(list.len()));
    for item in list {
        if out.len() >= count {
            break;
        }
        let Ok(h) = RawHit::deserialize(item) else { continue };
        let url = h.url.or(h.link).unwrap_or_default();
        if url.is_empty() {
            continue;
        }
        let snippet = h.content.or(h.description).or(h.snippet).unwrap_or_default();
        out.push(SearchHit {
            title: clean_snippet(&h.title.unwrap_or_default()),
            url: url.into_owned(),
            snippet: clean_snippet(&snippet),
        });
    }
    Ok(out)
}

/// 把搜索结果整理成一段给模型看的上下文（放在 system 消息里）
pub fn context_block(query: &str, hits: &[SearchHit]) -> String {
    let mut s = format!("以下是针对用户问题「{query}」的联网搜索结果，请结合它们回答，并在引用处注明来源编号：\n");
    for (i, h) in hits.iter().enumerate() {
        s.push_str(&format!("\n[{}] {}\n{}\n{}\n", i + 1, h.title, h.url, h.snippet));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_provider_requests() {
        let j = search_job(SearchProvider::Brave, "", "k", "rust 异步", 5, Wire::H2).unwrap();
        assert_eq!(j.method, Method::GET);
        assert_eq!(j.path, "/res/v1/web/search?q=rust%20%E5%BC%82%E6%AD%A5&count=5");
        assert!(j.headers.iter().any(|(k, v)| k == "x-subscription-token" && v.is_sensitive()));

        let j = search_job(SearchProvider::Tavily, "", "tvly", "q", 3, Wire::H1).unwrap();
        assert_eq!((j.method, j.path.as_str()), (Method::POST, "/search"));
        let v: Value = serde_json::from_slice(j.body.as_ref().unwrap()).unwrap();
        assert_eq!(v["max_results"], 3);

        let j = search_job(SearchProvider::SearXng, "http://127.0.0.1:8888", "", "a&b", 3, Wire::H3).unwrap();
        assert_eq!(j.path, "/search?q=a%26b&format=json");
        assert_eq!(j.wire, Wire::H1, "明文地址只能走 HTTP/1.1");

        assert!(search_job(SearchProvider::Serper, "", "", "q", 3, Wire::H1).is_err(), "缺 Key");
        assert!(search_job(SearchProvider::SearXng, "", "", "q", 3, Wire::H1).is_err(), "缺地址");
    }

    #[test]
    fn parses_each_provider() {
        let brave = br#"{"web":{"results":[{"title":"A <strong>b</strong>","url":"https://a","description":"x &amp; y"}]}}"#;
        let h = parse_hits(SearchProvider::Brave, brave, 5).unwrap();
        assert_eq!(h, [SearchHit { title: "A b".into(), url: "https://a".into(), snippet: "x & y".into() }]);
        let serper = br#"{"organic":[{"title":"T","link":"https://s","snippet":"S"},{"title":"no url"}]}"#;
        assert_eq!(parse_hits(SearchProvider::Serper, serper, 5).unwrap().len(), 1);
        let tavily = br#"{"results":[{"title":"1","url":"u1","content":"c"},{"title":"2","url":"u2","content":"c"}]}"#;
        assert_eq!(parse_hits(SearchProvider::Tavily, tavily, 1).unwrap().len(), 1, "按 count 截断");
        assert!(parse_hits(SearchProvider::SearXng, b"<html>", 3).is_err());
        let long = "字".repeat(MAX_SNIPPET_CHARS + 20);
        assert_eq!(clean_snippet(&long).chars().count(), MAX_SNIPPET_CHARS + 1);
    }

    #[test]
    fn snippet_entities_are_decoded_exactly_once() {
        // 原文里写的就是 `&lt;`（转义成 `&amp;lt;` 下发）：只解一层
        assert_eq!(clean_snippet("a &amp;lt;b&amp;gt; c"), "a &lt;b&gt; c");
        // 解出来的 `<` 不当作标签吞掉后文
        assert_eq!(clean_snippet("1 &lt; 2 and <b>3</b> &gt; 2"), "1 < 2 and 3 > 2");
        assert_eq!(clean_snippet("&nbsp;x&nbsp;&nbsp;y &quot;z&quot; it&#39;s &amp; &unknown; &"), "x y \"z\" it's & &unknown; &");
    }

    #[test]
    fn a_bare_less_than_does_not_swallow_the_rest() {
        assert_eq!(clean_snippet("if a < b then c"), "if a < b then c");
        assert_eq!(clean_snippet("1<2 and x<y"), "1<2 and x<y");
        assert_eq!(clean_snippet("x <b>y</b> <!-- c --> z"), "x y z");
        assert_eq!(clean_snippet("broken <b unfinished"), "broken <b unfinished");
    }
}
