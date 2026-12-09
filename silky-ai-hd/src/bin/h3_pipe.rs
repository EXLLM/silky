//! QUIC + HTTP/3 版本。

use std::process::ExitCode;

fn main() -> ExitCode {
    stream_pipe::app::run(stream_pipe::transport::h3::H3)
}
