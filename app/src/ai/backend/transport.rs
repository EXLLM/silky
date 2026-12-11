//! 地址与协议：设置里的地址、协议换成传输方式，代理与 Key 的检查，供聊天、搜索、朗读共用。

use stream_pipe::client::Wire;
use stream_pipe::net::{ApiKey, NetTarget, Proxy};
use stream_pipe::search::SearchProvider;

use crate::data::store::{AttachKind, PresetRole, Protocol, SearchKind, Settings};
use crate::i18n::trf;

pub(super) fn provider_of(k: SearchKind) -> SearchProvider {
    match k {
        SearchKind::Tavily => SearchProvider::Tavily,
        SearchKind::Brave => SearchProvider::Brave,
        SearchKind::Serper => SearchProvider::Serper,
        SearchKind::SearXng => SearchProvider::SearXng,
    }
}

/// 语音合成实际使用的 (地址, Key)：留空沿用聊天的
pub(super) fn tts_endpoint(s: &Settings) -> (String, String) {
    let url = if s.tts.url.trim().is_empty() { s.chat_url() } else { s.tts.url.trim().to_owned() };
    let key = if s.tts.url.trim().is_empty() && s.tts.key.trim().is_empty() { s.api_key.trim() } else { s.tts.key.trim() };
    (url, key.to_owned())
}

/// 生成图片或视频实际使用的 (地址, Key)：留空沿用聊天的（同语音合成）
pub(crate) fn gen_endpoint(s: &Settings, kind: AttachKind) -> (String, String) {
    let g = s.media_gen.of(kind);
    let url = if g.url.trim().is_empty() { s.chat_url() } else { g.url.trim().to_owned() };
    let key = if g.url.trim().is_empty() && g.key.trim().is_empty() { s.api_key.trim() } else { g.key.trim() };
    (url, key.to_owned())
}

/// 关掉流式传输时，等一整段回复最多等多久
pub(super) const WHOLE_REPLY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

/// 设置里选的协议 → 实际使用的传输。明文 http 地址只能走 HTTP/1.1：h2c 与 HTTP/3 都需要 TLS，
/// 本机的本地 LLM 推理服务通常只开 http，选了别的协议也不该因此完全用不了
pub(crate) fn wire_for(protocol: Protocol, tls: bool) -> Wire {
    match protocol {
        _ if !tls => Wire::H1,
        Protocol::H3 => Wire::H3,
        Protocol::H2 => Wire::H2,
        Protocol::H1 => Wire::H1,
    }
}

/// 开了 Unix 套接字时，API 地址填的是套接字文件的路径（`/run/llm.sock`，接口路径写在 `:` 后面）：
/// 补上 `unix:` 交给 stream_pipe 解析。已经写成 `unix:` / `http+unix://` 的原样用
pub(crate) fn socket_url(url: &str, uds: bool) -> String {
    let url = url.trim();
    let written = ["unix:", "http+unix://"].iter().any(|p| url.get(..p.len()).is_some_and(|h| h.eq_ignore_ascii_case(p)));
    if uds && !written { format!("unix:{url}") } else { url.to_owned() }
}

/// 地址是否为明文 http（解析失败时按否处理，错误留给真正发请求时报告）
pub(crate) fn is_cleartext(url: &str) -> bool {
    NetTarget::from_url(url).is_ok_and(|t| !t.tls)
}

/// 明文 http 发往本机以外的主机：API Key 与对话内容会不加密地经过网络（本机的本地 LLM 推理服务不算）
pub(crate) fn exposes_key(url: &str) -> bool {
    let Ok(t) = NetTarget::from_url(url) else { return false;
    };
    if t.tls {
        return false;
    }
    let host = t.host.trim_start_matches('[').trim_end_matches(']');
    let local = host == "localhost"
        || host.ends_with(".localhost")
        || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback());
    !local
}

/// 补上环境变量里的代理（与命令行版本一致：HTTP/1.1 与 HTTP/2 支持 http / socks5 代理；
/// HTTP/3 走 UDP 直连，不读代理变量——否则一个无效的 all_proxy 会让根本不经代理的请求报错）。
/// 聊天、搜索、朗读都经这里：原实现只有聊天读代理，搜索与朗读配置了代理也照样直连
pub(super) fn add_proxy(target: &mut NetTarget, wire: Wire) -> Result<(), String> {
    if wire.supports_proxy() {
        target.proxy = Proxy::from_env(target).map_err(|e| trf("代理配置无效：{}", &[&format!("{:#}", e)]))?;
    }
    Ok(())
}

/// 解析用户填写的地址，选定传输，并补上环境变量里的代理
pub(crate) fn target_for(url: &str, protocol: Protocol) -> Result<(NetTarget, Wire), String> {
    let mut target = NetTarget::from_url(url).map_err(|e| format!("{e:#}"))?;
    target.show_reasoning = false;
    let wire = wire_for(protocol, target.tls);
    add_proxy(&mut target, wire)?;
    Ok((target, wire))
}

pub(super) fn key_for(raw: &str) -> Result<ApiKey, String> {
    ApiKey::new(raw).map_err(|e| format!("{e:#}"))
}

pub(super) fn preset_role(r: PresetRole) -> &'static str {
    match r {
        PresetRole::System => "system",
        PresetRole::User => "user",
        PresetRole::Assistant => "assistant",
    }
}
