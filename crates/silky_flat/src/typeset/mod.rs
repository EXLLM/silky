//! 文字系统：字体库（cosmic-text / fontdb）、字体解析、整形与折行、字形栅格化。
//!
//! 整形结果按（文本，字号，各段字体）缓存：还有人拿着的行一直留着，没人拿着的按占用从最久没用的丢起
//!
//! - `fonts`：Typesetter 与字体解析
//! - `shaped`：整形结果与行的形状
//! - `block`：TextBlock
//! - `cache`：整形结果的缓存
//! - `raster`：字形栅格化与微调
//! - `state`：锁里的状态与实际工作
//! - `locale`：系统与界面语言

mod block;
mod cache;
mod fonts;
mod locale;
mod raster;
mod shaped;
mod state;

pub use block::*;
use cache::*;
pub use fonts::*;
use locale::*;
pub use raster::*;
pub use shaped::*;
use state::*;

#[cfg(all(test, not(any(target_os = "android", target_os = "ios"))))]
#[path = "typeset_test.rs"]
mod tests;
