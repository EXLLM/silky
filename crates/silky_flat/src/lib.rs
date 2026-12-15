//! silky_flat：平表界面，连同它下面的窗口、输入、文字和 wgpu 渲染器（原 silky_flat，已并入）。
//!
//! 窗口由多张平表组成，每行是一个 64 字节的节点。依赖变动时重写对应的表，与上一遍逐字节比较。
//! 未变的节点沿用排好的位置和图元。
//!
//! - 写（ui.rs）：视图是只读的函数，拿着笔 [`Ui`] 一行行写；每行直接引用样式常量（style.rs）；
//!   事件是 Copy 闭包，按字节放在表里（frame.rs），不装箱；
//! - 比、排、摆、发图元（engine.rs）：按 id 把两张表对上，槽（slots.rs）跨帧留着每个节点的东西；
//!   排版（solve.rs）按表增量求解；字走文字系统（text.rs，下面是 typeset.rs）；
//! - 动（motion.rs）：每个节点都是显卡上的一层。图元只有相对节点的位置，滚动、动画、悬停只改节点表、外观表，
//!   不跑视图、不排版、不重发图元（高度伸缩、换字这些本来就要排版的除外）；
//! - 显卡（flat.rs、renderer/flat.rs）：32 字节的图元加几张数据贴图；
//! - 输入（edit.rs、field.rs、lines.rs、typing.rs）：内容在应用状态里，怎么显示归引擎；逐字入场见 rise；
//! - 窗口（screen.rs、table.rs）：世界改过就重写各块平表，插入内表的行决定绘制与交互的次序，屏保存已发布的输入路由。
//!
//! - 运行时（run.rs）：世界是一个普通的值，事件和投递来的工作拿着它跑，改过就加代数，屏重写各张表；
//! - 窗口（pane.rs、pane_surface.rs）：屏按需更新平表并分发输入，窗口提交场景，衔接平台帧时钟与输入法；
//! - 动画层（sway.rs）：仅改位移与不透明度时，可以沿用场景，按时钟推进动画；
//! - 文字（typeset.rs）：cosmic-text 的字体库与整形、自己的折行，自己的栅格化（glyph_raster.rs 精确面积、glyph_color.rs 彩色字形）进字形贴图集（atlas.rs）；
//! - 渲染器（renderer/）：一个统一着色器画矩形、阴影、字形、图片、渐变、路径贴图，另有模糊精灵、背景拷贝与自定义绘制；
//!   像素也只重画变了的那一块（renderer/damage.rs）；
//! - 平台（platform/）：桌面端是 winit，Android 与 iOS 直接用系统接口，headless.rs 是没有窗口的，测量与回归测试用。
//!
//! 为什么世界一改就重写整张表再比，而不是保留一棵节点树、按读到的状态精确失效：
//! - 后半段本来就是保留的：槽留着每个节点的位置、尺寸、整形好的字和动画，外观、组的位姿、排版的脏标记都只动受影响的节点。
//!   两种做法只差在怎么发现变了什么：这里是重写后按 64 字节的行逐字节比，那边是读跟踪加失效传播；
//! - 重写的量有上限：列表只写视口附近的条目，相同的子树整段比过就跳，一行连写带比约 0.15µs，对话再长一张表也是一两百行。
//!   精确失效最多省下这一段，流式、滚动时每帧不到 20µs（app 的 root_test 里 frame_costs 可以量）；
//! - 全量重写不会漏：视图读了什么都照新的写，漏登记一个依赖、画面停在旧样子的那类问题在这里不存在。
//!   读跟踪还要每次读都记账、每个订阅占内存，换主题、改窗口宽这类大范围的变化反而更慢；
//! - 世界因此是一个普通的值，处理函数直接改字段，不用把状态包成信号。
//! 要让局部更新再快，先在这上面加按版本号的子树记忆（版本没变，上一帧那段行原样拷过来），不换架构。
//! 值得做的时候：某张表一次写表超过 200µs 上下，或白写（重写了、画面没变）占到 tree 时间的一成以上。

pub mod edit;
mod engine;
mod field;
mod frame;
mod table;
mod layout_types;
mod lines;
mod motion;
mod reflect;
mod paints;
mod pose;
mod screen;
pub mod profile;
pub mod rise;
pub mod spring;
mod slots;
mod solve;
pub mod strs;
mod style;
mod text;
mod text_fx;
mod typing;
mod ui;

#[cfg(test)]
mod areas;
#[cfg(test)]
mod check;
#[cfg(test)]
mod pixels;
#[cfg(test)]
mod screen_test;
#[cfg(test)]
mod typed;

pub use edit::{Edit, Rows, DEFAULT_INPUT_BYTES};
pub use engine::{Engine, Hit, Tick};
pub use field::{EditLook, Flash, Marks, Show, CARET_FADE_IN, CARET_FADE_OUT, CARET_IDLE, CARET_SLIDE, CARET_W, CARET_WRAP, FOCUS_EASE, FOCUS_SEC};
pub use frame::{Drag, DragPhase, Drawn, Entry, Fire, Row, Scroller, Seat, Span, Spot, Watch};
pub use pose::{PoseHandle, PoseUpdate};
pub use table::{Flat, FlatView, Step};
pub use layout_types::*;
pub use lines::{Area, EditScroll};
pub use solve::Layout;
pub use screen::{Hooked, Screen};
pub use style::*;
pub use text::{GlyphZoom, Glyphs};
pub use ui::{hash, Rest, Ui};

pub(crate) type FastMap<K, V> = std::collections::HashMap<K, V, foldhash::fast::RandomState>;

#[inline]
pub(crate) fn mix(a: u64, b: u64) -> u64 {
    let m = u128::from(a ^ 0x9e37_79b9_7f4a_7c15) * u128::from(b ^ 0xe703_7ed1_a0b4_28db);
    (m as u64) ^ (m >> 64) as u64
}

// ---- 运行时：窗口、输入、文字、渲染器 ----

mod run;
mod atlas;
mod color;
pub mod ease;
mod drawing;
mod executor;
mod fast_hash;
pub mod flat;
mod frame_clock;
mod frame_limit;
mod font_reserve;
pub mod fx;
mod geometry;
mod glyph_color;
mod glyph_raster;
pub mod gestures;
mod image;
mod input;
mod sway;
mod path;
pub mod platform;
pub mod renderer;
mod scene;
mod segment;
mod arc_str;
mod font;
mod typeset;
mod velocity;
mod pane;
mod pane_surface;

pub use run::*;
pub use color::*;
pub use drawing::*;
pub use ease::{set_accel_carry, Curve, Track};
pub use executor::{block_on, ThreadPool, LocalExecutor, Task, Timer};
pub use frame_clock::{input_time, last_replay, now, wall_now};
pub use frame_limit::{frame_limit, set_frame_limit, FrameLimit, FRAME_CAP_RANGE};
pub use geometry::*;
pub use image::{cover_uv, Bitmap};
pub use input::*;
pub use sway::{merge_edges, Motion, Pose, Sway};
pub use path::*;
pub use platform::{CapMode, ColorScheme, ImeEdit, ImeState, ImeTarget, EnterKey, ImeConfig, PaneOptions};
pub use renderer::GpuContext;
pub use arc_str::Str;
pub use font::*;
pub use typeset::*;
pub use velocity::VelocityTracker;
pub use text_fx::{set_shimmer, set_text_fx, shimmer, text_fx, TextFx, TextWave};
pub use pane::*;
pub use pane_surface::*;

pub use ::image as image_crate;
pub use wgpu;


/// 应用入口
/// 进入事件循环。on_launch 在可以开窗口时调用一次（在里面 Rt::open）
pub fn launch(on_launch: impl FnOnce(&mut Rt) + 'static) {
    {
        let platform = platform::current();
        let app = Rt::new_cell(platform.clone());
        let fg = app.borrow().local().clone();
        fg.set_wake(platform.waker());
        // 事件循环醒来（或每轮事件处理完）：跑前台任务，再派发它们积下的效果
        // 队列空着也要调用：run_pending 负责清掉“已叫醒”标记。任务在 run_pending 里新建、当轮就跑完时，
        // 它留下的唤醒到来时队列已空；若跳过，标记一直为真，之后其他线程的唤醒全被吞掉（Android 只靠这条路醒来）
        platform.set_on_wake(Box::new(move || fg.run_pending()));
        // 平台的回调都在事件处理的最外层，这时应用没被借着；万一借着（回调里又进了事件循环）就算了，不 panic
        let quit_app = app.clone();
        platform.set_on_terminate(Box::new(move || {
            if let Ok(mut rt) = quit_app.try_borrow_mut() {
                rt.quit();
            }
        }));
        let bg_app = app.clone();
        platform.set_on_background(Box::new(move || {
            if let Ok(mut rt) = bg_app.try_borrow_mut() {
                rt.entered_background();
            }
        }));
        let launch_app = app.clone();
        platform.run(Box::new(move || {
            let mut rt = launch_app.borrow_mut();
            rt.update(None, |rt, _| {
                redraw_on_shader_change(rt);
                on_launch(rt)
            });
        }));
        // 桌面端 run 不返回；移动端事件循环归系统，run 立即返回：应用在进程存活期间一直在
        std::mem::forget(app);
    }
}

/// 着色器源码改了（热重载，见 silky_shader）：各窗口重画一帧，渲染器和自定义绘制在画之前换上新管线
fn redraw_on_shader_change(rt: &mut Rt) {
    use futures::StreamExt;
    if !silky_shader::enabled() {
        return;
    }
    let (tx, mut rx) = futures::channel::mpsc::unbounded::<()>();
    silky_shader::on_change(move || {
        let _ = tx.unbounded_send(());
    });
    let link = rt.link();
    rt.local().spawn(async move {
        while rx.next().await.is_some() {
            let _ = link.rt(Rt::redraw_window);
        }
    })
    .detach();
}
