//! 本地 agent：AI 在这台电脑上运行命令、读写文件、按名字找文件、搜文件内容（bash、read、write、edit、glob、grep），
//! 读网页、联网搜索（fetch、web_search，见 web.rs），看后台命令（job），
//! 还能把一件事整个交给子代理（task，见 view/chat/turn.rs 的 start_task）、记一份任务清单（todo）、
//! 列出几个方案请对方选（ask，输入框上方的表格，见 view/chat/input_view.rs）。
//! read 读到图片时结果里留一个记号（IMAGE_MARK），发请求时换成图片本身（见 backend.rs 的 attach_images）。
//! 调用是回复里的工具标记 `<agent_start>工具名 {JSON 参数}<agent_end>`，或者接口原生的函数调用（换成同样的标记执行，见 tools.rs 开头、native.rs），结果作为通知交回给 AI，
//! AI 看了结果接着做（见 view/chat/turn.rs）。运行命令、写入和修改文件按设置里的模式放行：每次问对方、
//! 交给另一个 AI 审核（见 review.rs）、或者直接执行。
//!
//! Windows 上没有 bash：命令交给 PowerShell，工具也叫 powershell，停下时用 taskkill 连子进程一起杀。
//!
//! 提示词、工具说明与结果的格式照搬 deepseek-harness：工具说明来自 packages/shell/tool-bash、packages/fs/tool-fs、
//! packages/fs/tool-fs-search，用法指引是这几个包各自的 system-prompt section（按 core/system-prompt 的 SECTION_ORDERS 排），
//! 工作目录那一句是 session/working-directory 的 runtime context。harness 有、这里没有的东西（沙箱、后台任务、
//! `$DSH_*` 环境变量、结果太长时存盘再检索）从说明里拿掉了。
//!
//! 每次调用在自己的线程上执行：命令可能跑几分钟，不能占着界面线程或后台线程池。
//! 这一批调用作废时（Esc、对方发来新消息、切换对话）正在跑的命令连同它启动的子进程一起杀掉（见 Stops）
//!
//! - `prompt`：提示词与工具说明
//! - `call`：工具标记的解析、参数、执行入口、交回的通知
//! - `files`：路径解析，read、write、edit
//! - `search`：glob、grep
//! - `bash`：运行命令，保活
//! - `jobs`：后台命令

mod bash;
mod call;
mod files;
mod jobs;
mod prompt;
mod search;

pub(crate) use bash::*;
pub(crate) use call::*;
pub(crate) use files::*;
pub(crate) use jobs::*;
pub(crate) use prompt::*;
use search::*;

#[cfg(test)]
#[path = "agent_test.rs"]
mod tests;
