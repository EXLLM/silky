//! 背景：来源（Source）、背景的帧与切换、Backdrop 的加载与播放、视频、场景（Scenery）。

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use image::DynamicImage;
use silky_flat::*;

use crate::gpu::{ActorLighting, Custom, SkyHost};
use crate::media::backdrop;
use crate::media::video::Player;
use crate::util::smootherstep;
use crate::view::widgets::kit::paint_cover;
use crate::view::World;

use super::*;

pub(crate) enum Source {
    /// 纯黑背景
    None,
    Loading,
    Ready,
    Failed(Str),
}

/// 视觉小说页面收起后，人物的形象再留这么久（见 unload_cast_later）
pub(super) const UNLOAD_CAST_AFTER: Duration = Duration::from_secs(30);

pub(super) struct Shown {
    pub(super) gen: u64,
    pub(super) image: Arc<Bitmap>,
    /// 准备好的时刻（淡入从这里算）
    pub(super) at: Instant,
}

/// 背景图当前帧：换图时保留旧图，直到新图接上
#[derive(Clone)]
pub(crate) enum BgFrame {
    /// 平常：一张图与它的淡入进度
    Still(Arc<Bitmap>, f32),
    /// 换图途中，t 为过渡的进度（0..1，未缓动）。out 表示移除或读图失败；新图还在读入时 t 为 0，旧图原样
    Swap { new: Option<Arc<Bitmap>>, old: Option<Arc<Bitmap>>, t: f32, out: bool },
}

/// 换图过渡的时长：与设置抽屉滑出来的时长相同
pub(crate) const SWAP_DUR: f32 = crate::view::widgets::drawer::PANEL_DUR;

/// 设置里的背景图：读入、做成显示用的贴图。根视图与设置面板共用
pub(crate) struct Backdrop {
    pub(super) path: String,
    pub(super) source: Source,
    /// 显示用的贴图：整张图转成预乘、带 mipmap 的一份（见 backdrop::display），帘幕、页面、设置里的预览都用它，
    /// 各按自己的显示框在显卡上缩放，窗口改大小时不用重做。这张图所在的页面没打开过就一直不读
    pub(super) have: Option<Shown>,
    /// 正在后台读入、做贴图
    pub(super) preparing: bool,
    /// 换图时递增：旧图的后台任务回来时据此丢弃结果
    pub(super) gen: u64,
    pub(super) _load: Option<Task<()>>,
    /// 换图时换下来的那一张：过渡放完之前留着垫在底下
    pub(super) gone: Option<Arc<Bitmap>>,
    /// 换图过渡的时长；普通预览只淡入新图
    pub(super) swap_dur: Option<f32>,
    /// 最近一次换图的时刻：过渡放完之前一直有值
    pub(super) swap_at: Option<Instant>,
    /// 是视频（见 video.rs）：上面那些管的是它的封面，播放见 video
    pub(super) is_video: bool,
    /// 封面（视频画面转正后）的尺寸：读好之后记着
    pub(super) poster: Option<(u32, u32)>,
    pub(super) playing: Option<Playing>,
    /// 后台任务交回来的结果：任务里够不着世界里的这一份，只留在这里叫醒世界，下一次 image 取走（见 settle）
    pub(super) mail: Rc<RefCell<Mail>>,
}

/// 后台交回来、还没取走的结果
#[derive(Default)]
pub(super) struct Mail {
    /// 读入、做成贴图的结果，与它属于哪一次换图
    pub(super) loaded: Option<(u64, Result<Arc<Bitmap>, String>)>,
    /// 视频换了尺寸、停稳了：(哪一次换图, 新的尺寸)
    pub(super) settled: Option<(u64, (u32, u32))>,
}

/// 视频背景的播放：画面尺寸跟着显示框，变了之后停稳一会儿再按新尺寸重开（拖着窗口改大小时不一直重开）
pub(super) struct Playing {
    pub(super) host: Arc<crate::gpu::VideoHost>,
    pub(super) player: Option<Arc<Player>>,
    /// 等着按这个尺寸重开
    pub(super) settle: Option<((u32, u32), Task<()>)>,
}

impl Playing {
    /// 正在显示的这一帧，做成界面的贴图。不透明，也就是预乘的，与图片背景一样带 mipmap（滑走时设置里的预览也用它）
    pub(super) fn snapshot(&self) -> Option<Arc<Bitmap>> {
        let player = self.player.as_ref()?;
        let frame = player.frame();
        let f = frame.as_ref()?;
        let buf = image::RgbaImage::from_raw(f.width, f.height, f.to_rgba())?;
        Some(Arc::new(Bitmap::new(buf).opaque().mipmapped()))
    }
}

impl Drop for Playing {
    fn drop(&mut self) {
        if let Some(p) = &self.player {
            p.stop();
        }
    }
}

/// 视频背景这一帧要画的那一路（见 Backdrop::video）
#[derive(Clone)]
pub(crate) struct VideoSrc {
    pub(super) host: Arc<crate::gpu::VideoHost>,
    pub(super) player: Arc<Player>,
}

impl VideoSrc {
    /// 铺满 b 的一层：radius 为圆角（逻辑像素），alpha 为不透明度。
    /// 同时登记按视频的帧率重放（别的都没动时不重画界面）
    pub(crate) fn paint(&self, b: Rect<Px>, radius: f32, alpha: f32, pane: &mut Pane) {
        pane.replay_frames_every(self.player.interval(), |_| true);
        let draw = crate::gpu::VideoDraw::new(self.host.clone(), self.player.clone(), radius * pane.scale_factor(), alpha);
        pane.draw_custom(b, Arc::new(draw));
    }
}

/// 视频换了尺寸之后停稳这么久再重开
pub(super) const RESIZE_SETTLE: Duration = Duration::from_millis(300);

/// 放掉一份贴图。同一个文件的贴图几处共用（见 backdrop::load_display）：别处还在用的不放，只丢掉这里的引用（没人画了渲染器过一会儿自己放掉）。
/// 推迟到这一段结束再数还有谁拿着：上一帧画它的那些（根视图的 Shell）要等这一段重写过才放手
pub(super) fn drop_later(image: Arc<Bitmap>, fx: &mut Fx<World>) {
    fx.later(move |_, fx| {
        if Arc::strong_count(&image) == 1 {
            fx.free_image(image);
        }
    });
}

impl Backdrop {
    pub(crate) fn new(path: &str, fx: &mut Fx<World>) -> Self {
        let mut b = Self {
            path: String::new(),
            source: Source::None,
            have: None,
            preparing: false,
            gen: 0,
            _load: None,
            gone: None,
            swap_dur: None,
            swap_at: None,
            is_video: false,
            poster: None,
            playing: None,
            mail: Rc::default(),
        };
        b.load(path, fx);
        b
    }

    /// 页面背景：之后每次换图（导入、移除）都播抽屉式过渡（见 frame）。启动时的第一张照旧淡入
    pub(crate) fn sliding(path: &str, fx: &mut Fx<World>) -> Self {
        Self { swap_dur: Some(SWAP_DUR), ..Self::new(path, fx) }
    }

    /// 视觉小说：旧图留到新图读好，再在原处交叉淡化
    pub(crate) fn crossfading(path: &str, fx: &mut Fx<World>) -> Self {
        Self { swap_dur: Some(IMAGE_FADE), ..Self::new(path, fx) }
    }

    pub(crate) fn source(&self) -> &Source {
        &self.source
    }

    /// 此刻读入（或要读入）的那张图
    pub(crate) fn path(&self) -> &str {
        &self.path
    }

    /// 换成 path 这张图（空串为纯黑）。真要显示时才在后台读入（见 image）
    pub(crate) fn load(&mut self, path: &str, fx: &mut Fx<World>) {
        self.reset(path, fx);
        self.source = if path.is_empty() { Source::None } else { Source::Loading };
    }

    /// 在后台读入、做成显示用的贴图；image 有现成解码好的原图时直接做（刚导入的）
    pub(super) fn prepare(&mut self, image: Option<Arc<DynamicImage>>, fx: &mut Fx<World>) {
        if self.preparing {
            return;
        }
        self.preparing = true;
        let (gen, p) = (self.gen, PathBuf::from(&self.path));
        let job = fx.bg(async move {
            match image {
                Some(img) => Ok(backdrop::display_decoded(&p, &img)),
                None => backdrop::load_display(&p),
            }
        });
        let mail = self.mail.clone();
        let post = fx.post();
        self._load = Some(fx.spawn(async move {
            let r = job.await;
            mail.borrow_mut().loaded = Some((gen, r));
            post.send(|_: &mut World, _| {});
        }));
    }

    /// 取走后台交回来的结果（image 与 video 每次先取）：读好的贴图换上，换过图的旧结果丢掉，视频停稳了按新尺寸重开
    pub(super) fn settle(&mut self, fx: &mut Fx<World>) {
        let loaded = self.mail.borrow_mut().loaded.take();
        if let Some((gen, r)) = loaded {
            if self.gen != gen {
                if let Ok(image) = r {
                    drop_later(image, fx);
                }
            } else {
                self.preparing = false;
                match r {
                    Ok(image) => {
                        let sz = image.size();
                        self.poster = Some((sz.width.max(0) as u32, sz.height.max(0) as u32));
                        self.have = Some(Shown { gen, image, at: silky_flat::now() });
                        self.source = Source::Ready;
                    }
                    Err(e) => {
                        self.source = Source::Failed(e.into());
                        if self.swap_at.is_some() {
                            self.swap_at = Some(silky_flat::now());
                        }
                    }
                }
            }
        }
        let settled = self.mail.borrow_mut().settled.take();
        if let Some((gen, want)) = settled {
            self.resize_video(gen, want);
        }
    }

    /// 刚导入、已经解码好的图直接用上
    pub(crate) fn set_decoded(&mut self, path: String, image: Arc<DynamicImage>, fx: &mut Fx<World>) {
        self.reset(&path, fx);
        self.poster = Some((image.width(), image.height()));
        self.source = Source::Ready;
        self.prepare(Some(image), fx);
    }

    pub(super) fn reset(&mut self, path: &str, fx: &mut Fx<World>) {
        path.clone_into(&mut self.path);
        self.gen += 1;
        self.is_video = crate::media::video::is_video(std::path::Path::new(path));
        self.poster = None;
        // 换掉就停（见 Playing 的 Drop）。正在播的视频用最后一帧参加过渡
        let last = self.playing.take().filter(|_| self.swap_dur.is_some()).and_then(|p| p.snapshot());
        self._load = None;
        self.preparing = false;
        let now = silky_flat::now();
        if let Some(old) = self.have.take() {
            // 过渡途中又换了一次：把已经占多数的那张图垫在底下
            let shown = last.unwrap_or(old.image);
            let unused = match self.swap_dur {
                Some(dur) if self.gone.is_none() || now.saturating_duration_since(old.at).as_secs_f32() >= dur * 0.5 => {
                    self.gone.replace(shown)
                }
                _ => Some(shown),
            };
            if let Some(image) = unused {
                drop_later(image, fx);
            }
        }
        self.swap_at = self.swap_dur.map(|_| now);
    }

    /// 页面背景这一帧的样子（换图途中见 BgFrame::Swap）
    pub(crate) fn frame(&mut self, fx: &mut Fx<World>) -> Option<BgFrame> {
        let new = self.image(fx);
        let Some((at, dur)) = self.swap_at.zip(self.swap_dur) else { return new.map(|(image, fade)| BgFrame::Still(image, fade));
        };
        let out = new.is_none() && !matches!(self.source, Source::Loading | Source::Ready);
        // 新图做好才开始过渡；移除、读不出来时从这一刻开始退场；还在读入时保持旧图
        let start = match &new {
            Some(_) => self.have.as_ref().map(|x| x.at),
            None if out => Some(at),
            None => None,
        };
        let t = start.map_or(0.0, |s| silky_flat::now().saturating_duration_since(s).as_secs_f32() / dur);
        if t >= 1.0 {
            if let Some(image) = self.gone.take() {
                drop_later(image, fx);
            }
            self.swap_at = None;
            return new.map(|(image, _)| BgFrame::Still(image, 1.0));
        }
        let old = self.gone.clone();
        if new.is_none() && old.is_none() {
            return None;
        }
        Some(BgFrame::Swap { new: new.map(|(image, _)| image), old, t, out })
    }

    /// 图此刻准备好了（image 不是 None）
    pub(crate) fn ready(&self) -> bool {
        matches!(self.source, Source::Ready | Source::Loading) && self.have.as_ref().is_some_and(|x| x.gen == self.gen)
    }

    /// 此刻没有东西可画（frame 会是 None）：没有图、读不出来、还没读好，也没有正在退场的旧图
    pub(crate) fn blank(&self) -> bool {
        // 旧图还垫着：新图在读入，或者正往外滑
        let out = !matches!(self.source, Source::Loading | Source::Ready);
        let leaving = self.gone.is_some() && self.swap_at.zip(self.swap_dur).is_some_and(|(at, dur)| !out || silky_flat::now().saturating_duration_since(at).as_secs_f32() < dur);
        !self.ready() && !leaving
    }

    /// 显示用的贴图（任意显示尺寸都用它，按 cover 贴出来）：还没有时在后台读入。返回图与它的淡入进度（0..1）
    pub(crate) fn image(&mut self, fx: &mut Fx<World>) -> Option<(Arc<Bitmap>, f32)> {
        self.settle(fx);
        if !matches!(self.source, Source::Ready | Source::Loading) {
            return None;
        }
        let gen = self.gen;
        if self.have.as_ref().is_none_or(|x| x.gen != gen) {
            self.prepare(None, fx);
        }
        let x = self.have.as_ref().filter(|x| x.gen == gen)?;
        let fade = smootherstep(silky_flat::now().saturating_duration_since(x.at).as_secs_f32() / IMAGE_FADE);
        Some((x.image.clone(), fade))
    }
}

impl Backdrop {
    /// 视频背景在显示框 w×h（设备像素）里这一帧要画的那一路，盖在封面上。不是视频、封面还没好时为 None。
    /// 第一次要时才开始播（从头）；停得太久退掉了的、按新尺寸重开的，都从停下的地方接着
    pub(crate) fn video(&mut self, w: u32, h: u32, fx: &mut Fx<World>) -> Option<VideoSrc> {
        self.settle(fx);
        if !self.is_video || !matches!(self.source, Source::Ready) || w == 0 || h == 0 {
            return None;
        }
        let src = self.poster?;
        let want = crate::media::video::decode_size(src, (w, h));
        let path = PathBuf::from(&self.path);
        let gen = self.gen;
        let p = self.playing.get_or_insert_with(|| Playing { host: crate::gpu::VideoHost::new(), player: None, settle: None });
        match &p.player {
            None => p.player = Some(Player::start(path, want, 0.0)),
            // 出了错的不重开（错误显示在设置里），停久了退掉的接着播
            Some(pl) if pl.stopped() && pl.error().is_none() => p.player = Some(Player::start(path, want, pl.position())),
            Some(pl) if pl.size() != want && !pl.stopped() => {
                if p.settle.as_ref().map(|(s, _)| *s) != Some(want) {
                    let mail = self.mail.clone();
                    let post = fx.post();
                    let task = fx.spawn(async move {
                        silky_flat::Timer::after(RESIZE_SETTLE).await;
                        mail.borrow_mut().settled = Some((gen, want));
                        post.send(|_: &mut World, _| {});
                    });
                    p.settle = Some((want, task));
                }
            }
            Some(_) => p.settle = None,
        }
        // 放不了的不画（底下的封面照旧），也不为它重放
        p.player.clone().filter(|pl| pl.error().is_none()).map(|player| VideoSrc { host: p.host.clone(), player })
    }

    pub(super) fn resize_video(&mut self, gen: u64, want: (u32, u32)) {
        let Some(p) = self.playing.as_mut().filter(|_| self.gen == gen) else { return;
        };
        if p.settle.as_ref().map(|(s, _)| *s) != Some(want) {
            return;
        }
        p.settle = None;
        let seek = p.player.as_ref().map_or(0.0, |pl| pl.position());
        // 旧的那一路这就停掉；显卡那边留着它的最后一帧，新的第一帧到了再换
        if let Some(old) = &p.player {
            old.stop();
        }
        p.player = Some(Player::start(PathBuf::from(&self.path), want, seek));
    }

    /// 视频放不了时的原因
    pub(crate) fn video_error(&self) -> Option<String> {
        self.playing.as_ref()?.player.as_ref()?.error()
    }
}

/// 帘幕的背景：天空，或背景图（连同盖在封面上的视频）
#[derive(Clone)]
pub(in crate::view) enum Scenery {
    Sky(Arc<SkyHost>),
    Image { frame: BgFrame, video: Option<VideoSrc>, light: Option<(Custom, ActorLighting)> },
}

impl Scenery {
    /// 铺满窗口大小的 b
    pub(super) fn paint(&self, sky: Option<&crate::gpu::Custom>, b: Rect<Px>, pane: &mut Pane) {
        match self {
            Self::Sky(_) => {
                if let Some(sky) = sky {
                    sky.paint(b, pane);
                }
            }
            Self::Image { frame: BgFrame::Still(image, fade), video, light } => {
                paint_cover(pane, image.clone(), b, 0.0, *fade);
                if let Some((light, _)) = light {
                    light.paint(b, pane);
                }
                if let Some(v) = video {
                    v.paint(b, 0.0, *fade, pane);
                }
            }
            Self::Image { frame: BgFrame::Swap { new, old, t, out }, .. } => {
                let fade = smootherstep(*t);
                if let Some(old) = old {
                    paint_cover(pane, old.clone(), b, 0.0, if *out { 1.0 - fade } else { 1.0 });
                }
                if let Some(new) = new {
                    paint_cover(pane, new.clone(), b, 0.0, fade);
                }
            }
        }
    }

    pub(super) fn sky(&self) -> Option<&Arc<SkyHost>> {
        match self {
            Self::Sky(s) => Some(s),
            Self::Image { .. } => None,
        }
    }

    pub(in crate::view) fn lighting(&self) -> Option<ActorLighting> {
        match self {
            Self::Sky(sky) => Some(ActorLighting::Sky(sky.clone())),
            Self::Image { light, .. } => light.as_ref().map(|(_, lighting)| lighting.clone()),
        }
    }
}
