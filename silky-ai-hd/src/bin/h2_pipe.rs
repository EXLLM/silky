//! TCP + TLS 1.3 + HTTP/2 版本。

use std::process::ExitCode;

fn main() -> ExitCode {
    stream_pipe::app::run(stream_pipe::transport::h2::H2)
}
