//! 设置与对话记录：内存中的权威副本 + 后台单线程落盘。
//!
//! - 设置写在配置目录 `silky/settings.json`；
//! - 每个对话一个文件，在数据目录 `silky/conversations/<id>.json`，启动时整体读入；
//! - 目录名不跟旧版共用、第一次启动从旧版目录拷过来，见 APP_DIR；
//! - Unix 上目录 0700、文件 0600：设置里有 API Key，对话内容同样私密，不该对同机其他用户可读；
//! - 写盘交给唯一的后台线程顺序执行（先写临时文件再 rename），UI 线程只做序列化。
//!   多个写请求若并发执行，后发的旧快照可能覆盖先到的新快照，所以必须串行。
//!   临时文件名带进程号：同时开着几个窗口（几个进程）时，各自的写入不会交错进同一个临时文件
//!
//! - `conv`：对话记录的数据结构与标题
//! - `disk`：后台单线程落盘、多实例时的三方合并
//! - `paths`：配置、数据目录的位置，旧版目录的迁移，原子写
//! - `live`：Store 本体与启动时的读入
//!
//! 设置的数据结构在 `data::settings`，这里原样转出，`store::Settings` 这样的老路径照用。

mod conv;
mod disk;
mod live;
mod paths;

pub(crate) use crate::data::settings::*;
pub(crate) use conv::*;
pub(crate) use disk::*;
pub(crate) use live::*;
pub(crate) use paths::*;
