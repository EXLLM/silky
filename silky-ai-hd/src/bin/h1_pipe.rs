//! TCP（明文或 TLS 1.2/1.3）+ HTTP/1.1 SSE 版本。
//!
//! 默认连接 https://api.deepseek.com；用 `PIPE_API_URL` 指向其他 OpenAI 兼容服务，
//! 例如本地 `http://127.0.0.1:11434/v1`（明文只允许本机/内网地址，见 `PIPE_ALLOW_INSECURE_HTTP`）。
//! 遵循 `https_proxy` / `http_proxy` / `all_proxy` / `no_proxy`（HTTP CONNECT 或 SOCKS5 代理）；
//! `PIPE_CA_FILE` 可追加信任的根证书。

use std::process::ExitCode;

fn main() -> ExitCode {
    stream_pipe::app::run(stream_pipe::transport::h1::H1)
}
