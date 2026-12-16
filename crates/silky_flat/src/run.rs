//! 运行时：一个应用世界、一个窗口、一只投递箱。
//!
//! 世界（应用自己的根结构）是一个普通的值，放在 Rt 里。事件、任务投递回来的、延后的工作都直接拿到它的 `&mut`，
//! 副作用（任务、剪贴板、窗口）走 [`Fx`]。默认拿着世界跑过一段就把代数加一。
//! 指针事件可用 Fx::rewrite_only 或 Fx::repaint_only 列出受影响的表，跳过这一次加代。
//! 代数变了，屏下一帧把各张表重写一遍，与上一遍逐字节比较，没变的不往下走。逐帧的一步和根准备默认没改，用返回值说改了没有。

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::future::Future;
use std::marker::PhantomData;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use anyhow::{anyhow, Result};
use futures::channel::oneshot;

use crate::executor::{ThreadPool, LocalExecutor, Task};
use crate::pane::Pane;
use crate::platform::{PaneOptions, Platform};
use crate::typeset::Typesetter;
use crate::Screen;

pub(crate) type RtCell = RefCell<Rt>;

thread_local! {
    /// 世界改过几次（这个线程上的所有应用一起数，只比相等）
    static EPOCH: Cell<u64> = const { Cell::new(1) };
}

/// 世界改过几次：屏拿它判断要不要重写表
pub(crate) fn epoch() -> u64 {
    EPOCH.get()
}

/// 投递来的一段工作：最外层结束时拿着世界跑
type Later = Box<dyn FnOnce(&mut Rt, Option<&mut Pane>)>;
type Inbox = Rc<RefCell<VecDeque<Later>>>;
type QuitFn = Box<dyn FnOnce(&mut Rt, Option<&mut Pane>)>;
type BackgroundFn = Box<dyn FnMut(&mut Rt, Option<&mut Pane>)>;

/// 系统对话框的回复：选定的东西，取消了为 None；对话框没能打开时为错误。
/// 平台没回话就没了（应用正在退出）也算取消
pub struct Picked<T>(oneshot::Receiver<Result<Option<T>>>);

impl<T> From<oneshot::Receiver<Result<Option<T>>>> for Picked<T> {
    fn from(rx: oneshot::Receiver<Result<Option<T>>>) -> Self {
        Self(rx)
    }
}

impl<T> Future for Picked<T> {
    type Output = Result<Option<T>>;
    fn poll(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<Self::Output> {
        std::pin::Pin::new(&mut self.0).poll(cx).map(|r| r.unwrap_or(Ok(None)))
    }
}

/// 文件选择框的结果：选中的路径
pub type PathPick = Picked<Vec<PathBuf>>;

/// 文件选择框选什么
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pick {
    File,
    Files,
    Folder,
}

enum PaneSlot {
    Vacant,
    Ready(Box<Pane>),
    Lent,
}

pub struct Rt {
    this: Weak<RtCell>,
    pub(crate) platform: Rc<dyn Platform>,
    fg: LocalExecutor,
    bg: ThreadPool,
    pub(crate) typeset: Arc<Typesetter>,
    /// 正被一段工作拿着时为 None
    world: Option<Box<dyn Any>>,
    pane: PaneSlot,
    inbox: Inbox,
    frame_wanted: bool,
    depth: usize,
    quit_hooks: Vec<QuitFn>,
    background_hooks: Vec<BackgroundFn>,
    quitting: Cell<bool>,
}

impl Rt {
    pub(crate) fn new_cell(platform: Rc<dyn Platform>) -> Rc<RtCell> {
        let typeset = Arc::new(Typesetter::new(platform.font_sources()));
        Rc::new_cyclic(|this| {
            RefCell::new(Rt {
                this: this.clone(),
                platform,
                fg: LocalExecutor::new(),
                bg: ThreadPool::new(),
                typeset,
                world: None,
                pane: PaneSlot::Vacant,
                inbox: Inbox::default(),
                frame_wanted: false,
                depth: 0,
                quit_hooks: Vec::new(),
                background_hooks: Vec::new(),
                quitting: Cell::new(false),
            })
        })
    }

    pub fn typesetter(&self) -> &Arc<Typesetter> {
        &self.typeset
    }

    pub(crate) fn local(&self) -> &LocalExecutor {
        &self.fg
    }

    pub(crate) fn link(&self) -> Link {
        Link(self.this.clone())
    }

    /// 往世界投递的口（任务、测试用）
    pub fn post<W: 'static>(&self) -> Post<W> {
        Post { link: self.link(), inbox: Rc::downgrade(&self.inbox), bg: self.bg.clone(), _w: PhantomData }
    }

    /// 只读地看世界（写表）。正被一段工作拿着时为 None
    pub fn world<W: 'static>(&self) -> Option<&W> {
        self.world.as_deref().map(|w| w.downcast_ref().expect("世界不是这个类型"))
    }

    pub(crate) fn touch(&mut self) {
        EPOCH.set(EPOCH.get() + 1);
        self.frame_wanted = true;
    }

    pub(crate) fn clear_frame_wanted(&mut self) {
        self.frame_wanted = false;
    }

    /// 一段对外的工作（平台回调、任务回来）：最外层结束时跑投递来的、要帧。
    /// 投递来的工作里再进来的深度至少是 2，不会重入这里的循环
    pub(crate) fn update<R>(&mut self, mut pane: Option<&mut Pane>, f: impl FnOnce(&mut Rt, Option<&mut Pane>) -> R) -> R {
        self.depth += 1;
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let r = f(self, pane.as_deref_mut());
            if self.depth == 1 {
                loop {
                    let later = self.inbox.borrow_mut().pop_front();
                    let Some(later) = later else { break };
                    later(self, pane.as_deref_mut());
                }
            }
            r
        }));
        self.depth -= 1;
        let r = match res {
            Ok(r) => r,
            Err(e) => std::panic::resume_unwind(e),
        };
        if self.depth == 0 && std::mem::take(&mut self.frame_wanted) {
            match (pane, &mut self.pane) {
                (Some(pane), _) => pane.request_update(),
                (None, PaneSlot::Ready(pane)) => pane.request_update(),
                _ => {}
            }
        }
        r
    }

    /// 拿着世界跑一段，算改过世界。世界正被拿着（重入）时返回 None
    pub(crate) fn enter<W: 'static, R>(&mut self, pane: Option<&mut Pane>, f: impl FnOnce(&mut W, &mut Fx<W>) -> R) -> Option<R> {
        let r = self.enter_still(pane, f);
        if r.is_some() {
            self.touch();
        }
        r
    }

    /// 同 enter，但不算改过（逐帧的一步、根准备：由它们自己说）
    pub(crate) fn enter_still<W: 'static, R>(&mut self, pane: Option<&mut Pane>, f: impl FnOnce(&mut W, &mut Fx<W>) -> R) -> Option<R> {
        self.enter_taking(pane, f).map(|(r, _)| r)
    }

    /// 同 enter_still，另外说这一段有没有拦下正在派发的事件（[`Fx::stop`]）
    pub(crate) fn enter_taking<W: 'static, R>(&mut self, pane: Option<&mut Pane>, f: impl FnOnce(&mut W, &mut Fx<W>) -> R) -> Option<(R, bool)> {
        self.update(pane, |rt, pane| {
            let mut w = rt.world.take()?;
            let mut fx = Fx { rt, pane, taken: false, local: false, _w: PhantomData };
            let r = f(w.downcast_mut().expect("世界不是这个类型"), &mut fx);
            let taken = fx.taken;
            rt.world = Some(w);
            Some((r, taken))
        })
    }

    /// 借出窗口、拿着世界跑一段（平台回调之外：测试）
    pub fn act<W: 'static, R>(&mut self, f: impl FnOnce(&mut W, &mut Fx<W>) -> R) -> Result<R> {
        self.with_pane(|pane, rt| rt.enter(pane, f))?.ok_or_else(|| anyhow!("世界正被占用"))
    }

    /// 借出窗口（没有窗口时为 None）
    pub(crate) fn with_pane<R>(&mut self, f: impl FnOnce(Option<&mut Pane>, &mut Rt) -> R) -> Result<R> {
        match &self.pane {
            PaneSlot::Lent => return Err(anyhow!("窗口正在使用中")),
            PaneSlot::Vacant => return Ok(self.update(None, |rt, _| f(None, rt))),
            PaneSlot::Ready(_) => {}
        }
        let PaneSlot::Ready(mut pane) = std::mem::replace(&mut self.pane, PaneSlot::Vacant) else { unreachable!() };
        self.pane = PaneSlot::Lent;
        let r = self.update(Some(&mut pane), |rt, pane| f(pane, rt));
        self.pane = if pane.removed { PaneSlot::Vacant } else { PaneSlot::Ready(pane) };
        Ok(r)
    }

    /// 借出窗口：平台回调、窗口自己的定时。一个应用只开一次窗口（世界随它建好，关掉之后不再开），
    /// 所以不用认是哪个窗口：没有窗口就是关掉了
    pub(crate) fn in_pane<R>(&mut self, f: impl FnOnce(&mut Pane, &mut Rt) -> R) -> Result<R> {
        match &self.pane {
            PaneSlot::Ready(_) => {}
            PaneSlot::Lent => return Err(anyhow!("窗口正在使用中")),
            PaneSlot::Vacant => return Err(anyhow!("窗口已关闭")),
        }
        self.with_pane(|pane, rt| f(pane.expect("刚看过有窗口"), rt))
    }

    /// 打开窗口、建好世界：build 拿到窗口，返回世界和画它的屏
    pub fn open<W: 'static>(&mut self, options: PaneOptions, build: impl FnOnce(&mut Fx<W>) -> (W, Screen<W>)) -> Result<()> {
        if !matches!(self.pane, PaneSlot::Vacant) || self.world.is_some() {
            return Err(anyhow!("应用已有窗口"));
        }
        let mut pane = Pane::new(options, self)?;
        self.pane = PaneSlot::Lent;
        let screen = self.update(Some(&mut pane), |rt, pane| {
            let (w, screen) = build(&mut Fx { rt, pane, taken: false, local: false, _w: PhantomData });
            rt.world = Some(Box::new(w));
            screen
        });
        pane.screen = Some(Box::new(screen));
        pane.redraw_all();
        self.pane = PaneSlot::Ready(Box::new(pane));
        Ok(())
    }

    pub fn redraw_window(&mut self) {
        if let PaneSlot::Ready(pane) = &mut self.pane {
            pane.redraw_all();
        }
    }

    /// 移动端切到了后台，之后进程随时可能被冻结或杀掉。
    pub(crate) fn entered_background(&mut self) {
        let mut hooks = std::mem::take(&mut self.background_hooks);
        let _ = self.with_pane(|mut pane, rt| {
            for hook in &mut hooks {
                hook(rt, pane.as_deref_mut());
            }
        });
        hooks.append(&mut self.background_hooks);
        self.background_hooks = hooks;
    }

    pub fn quit(&mut self) {
        self.quit_in(None);
    }

    /// 退出，pane 是已经借着的窗口：投递来的 fx.quit 在借窗口的那一段里跑，再借一次会失败，钩子就都丢了
    fn quit_in(&mut self, pane: Option<&mut Pane>) {
        if self.quitting.replace(true) {
            return;
        }
        let hooks = std::mem::take(&mut self.quit_hooks);
        let run = |rt: &mut Rt, mut pane: Option<&mut Pane>| {
            for hook in hooks {
                hook(rt, pane.as_deref_mut());
            }
        };
        match pane {
            Some(pane) => run(self, Some(pane)),
            None if matches!(self.pane, PaneSlot::Ready(_)) => {
                let _ = self.with_pane(|pane, rt| run(rt, pane));
            }
            None => run(self, None),
        }
        self.platform.quit();
    }
}

/// 拿着世界的这一段里能做的事：窗口、任务、平台
pub struct Fx<'a, W> {
    rt: &'a mut Rt,
    pane: Option<&'a mut Pane>,
    /// 这一段拦下了正在派发的事件
    taken: bool,
    pub(crate) local: bool,
    _w: PhantomData<fn(&mut W)>,
}

impl<'a, W: 'static> Fx<'a, W> {
    pub fn try_pane(&mut self) -> Option<&mut Pane> {
        self.pane.as_deref_mut()
    }

    pub fn pane(&mut self) -> &mut Pane {
        self.try_pane().expect("这一段没有借到窗口")
    }

    pub fn typesetter(&self) -> &Arc<Typesetter> {
        &self.rt.typeset
    }

    /// 这一段结束后再拿着世界跑（排在已经投递的后面）
    pub fn later(&mut self, f: impl FnOnce(&mut W, &mut Fx<W>) + 'static) {
        self.rt.inbox.borrow_mut().push_back(Box::new(move |rt, pane| {
            rt.enter(pane, f);
        }));
    }

    /// 任务里往世界投递用它
    pub fn post(&self) -> Post<W> {
        self.rt.post()
    }

    /// 前台任务：在界面线程上跑，要改世界就带上一只投递口（[`Fx::post`]）
    pub fn spawn<R: 'static>(&self, f: impl Future<Output = R> + 'static) -> Task<R> {
        self.rt.fg.spawn(f)
    }

    pub fn bg<R: Send + 'static>(&self, f: impl Future<Output = R> + Send + 'static) -> Task<R> {
        self.rt.bg.spawn(f)
    }

    /// Ui 指针事件回调中声明本次修改只影响指定的表，下一帧重写它。
    /// 多次调用取并集。调用方必须列全读取者；根准备也依赖此值或依赖不明时，
    /// 保留默认的全局更新。仅作用于当前回调，其他回调及 later 的工作仍独立通知。
    pub fn rewrite_only(&mut self, table: &crate::FlatView<W>) {
        table.rewrite();
        self.local = true;
        self.rt.frame_wanted = true;
    }

    /// 同 Self::rewrite_only，只需重新执行绘制闭包时用，见 FlatView::repaint。
    pub fn repaint_only(&mut self, table: &crate::FlatView<W>) {
        table.repaint();
        self.local = true;
        self.rt.frame_wanted = true;
    }

    /// 正在派发的事件到这里为止，不再往外层传（只在事件里跑的这一段有效）
    pub fn stop(&mut self) {
        self.taken = true;
    }

    /// 下一帧整个重画
    pub fn redraw_all(&mut self) {
        match self.pane.as_deref_mut() {
            Some(pane) => pane.redraw_all(),
            None => self.rt.redraw_window(),
        }
    }

    /// 这一段结束后退出
    pub fn quit(&mut self) {
        self.rt.inbox.borrow_mut().push_back(Box::new(|rt, pane| rt.quit_in(pane)));
    }

    /// 退出之前（同步跑完，之后进程就结束了）
    pub fn on_quit(&mut self, f: impl FnOnce(&mut W, &mut Fx<W>) + 'static) {
        self.rt.quit_hooks.push(Box::new(move |rt, pane| {
            rt.enter(pane, f);
        }));
    }

    /// 移动端切到后台时
    pub fn on_background(&mut self, mut f: impl FnMut(&mut W, &mut Fx<W>) + 'static) {
        self.rt.background_hooks.push(Box::new(move |rt, pane| {
            rt.enter(pane, &mut f);
        }));
    }

    pub fn set_clipboard_text(&self, text: String) {
        self.rt.platform.set_clipboard_text(text);
    }

    pub fn clipboard_text(&self) -> Option<String> {
        self.rt.platform.clipboard_text()
    }

    pub fn open_url(&self, url: &str) {
        self.rt.platform.open_url(url);
    }

    /// 界面用的深浅色：标题栏、系统的文字菜单、启动时的底色跟着换。
    /// 系统此刻的外观见 [`crate::platform::system_dark`]
    pub fn set_color_scheme(&self, scheme: crate::platform::ColorScheme) {
        self.rt.platform.set_color_scheme(scheme);
    }

    /// 用系统的默认程序打开本地文件（open_url 不开 file:// 网址）。由系统按扩展名选程序：
    /// 来自不可信内容的文件只能交过来只给看的类型（网页、图片、PDF），可执行的、.desktop 之类绝不能交。返回是否交出去了
    pub fn open_file(&self, path: &std::path::Path) -> bool {
        self.rt.platform.open_file(path)
    }

    /// 弹出文件选择框，title 是框的标题
    pub fn pick(&self, what: Pick, title: impl Into<crate::Str>) -> PathPick {
        self.rt.platform.pick(what, title.into())
    }

    /// 把应用存在自己目录里的文件交到用户看得到的地方（Android 的“下载/subdir”），结果是给用户看的位置。
    /// 桌面端与 iOS 的文件本来就在用户看得到的地方：结果为 None，文件留在原处
    pub fn export_file(&self, path: &std::path::Path, name: &str, subdir: &str) -> Picked<String> {
        self.rt.platform.export_file(path, name, subdir).into()
    }

    /// 释放图片在显卡上的贴图（下一帧起生效）
    pub fn free_image(&mut self, image: Arc<crate::Bitmap>) {
        crate::image::release(&image);
    }
}

/// 运行时的弱引用：窗口自己的定时、平台回调借出窗口
#[derive(Clone)]
pub(crate) struct Link(Weak<RtCell>);

impl Link {
    pub(crate) fn rt<R>(&self, f: impl FnOnce(&mut Rt) -> R) -> Result<R> {
        let cell = self.0.upgrade().ok_or_else(|| anyhow!("应用已退出"))?;
        let mut rt = cell.try_borrow_mut().map_err(|_| anyhow!("应用正被占用"))?;
        Ok(rt.update(None, |rt, _| f(rt)))
    }

    pub(crate) fn in_pane<R>(&self, f: impl FnOnce(&mut Pane, &mut Rt) -> R) -> Result<R> {
        let cell = self.0.upgrade().ok_or_else(|| anyhow!("应用已退出"))?;
        let mut rt = cell.try_borrow_mut().map_err(|_| anyhow!("应用正被占用"))?;
        rt.in_pane(f)
    }

    /// 运行时这会儿没被借着：把投递来的跑掉（借着的话，借它的那一段结束时会跑）
    fn drain(&self) {
        if let Some(cell) = self.0.upgrade()
            && let Ok(mut rt) = cell.try_borrow_mut()
        {
            let _ = rt.with_pane(|_, _| ());
        }
    }
}

/// 任务里往世界投递：投递的工作在界面线程上拿着世界跑，跑完按改过世界算
pub struct Post<W> {
    link: Link,
    inbox: Weak<RefCell<VecDeque<Later>>>,
    bg: ThreadPool,
    _w: PhantomData<fn(&mut W)>,
}

impl<W> Clone for Post<W> {
    fn clone(&self) -> Self {
        Self { link: self.link.clone(), inbox: self.inbox.clone(), bg: self.bg.clone(), _w: PhantomData }
    }
}

impl<W: 'static> Post<W> {
    /// 投递一段工作。应用已经退出时什么也不做
    pub fn send(&self, f: impl FnOnce(&mut W, &mut Fx<W>) + 'static) {
        let Some(inbox) = self.inbox.upgrade() else { return };
        inbox.borrow_mut().push_back(Box::new(move |rt, pane| {
            rt.enter(pane, f);
        }));
        self.link.drain();
    }

    /// 投递一段工作，等它的结果。应用已经退出时为错误
    pub fn ask<R: 'static>(&self, f: impl FnOnce(&mut W, &mut Fx<W>) -> R + 'static) -> impl Future<Output = Result<R>> {
        let (tx, rx) = oneshot::channel();
        self.send(move |w, fx| {
            let _ = tx.send(f(w, fx));
        });
        async move { rx.await.map_err(|_| anyhow!("应用已退出")) }
    }

    pub fn bg<R: Send + 'static>(&self, f: impl Future<Output = R> + Send + 'static) -> Task<R> {
        self.bg.spawn(f)
    }
}
