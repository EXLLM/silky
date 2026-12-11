//! 附件的缩略图：图片解码缩小、视频用 FFmpeg 取首帧（见 media/video.rs 的 grab_poster；手机上没有 FFmpeg，视频只有占位的样子）。
//! 解码都在后台线程：几千像素的照片在界面线程上解要上百毫秒，添加附件、打开对话的那一下就顿住。
//! 画的时候问一声（get），还没有的记下来，这一帧画完统一交给后台（take_wants → load）；解好了记下时刻，图由虚到实地显出来（reveal）。
//! 贴图占显存：最多留 max 张，满了最早显出来的那张让位

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use silky_flat::*;

use crate::data::store::AttachKind;
use crate::util::smootherstep;
use crate::view::World;

/// 显出来的时长与开头的模糊（σ，px）
const REVEAL_SEC: f32 = 0.6;
const REVEAL_BLUR: f32 = 16.0;

/// 一张缩略图此刻的情形
#[derive(Clone)]
pub(crate) enum Thumb {
    /// 解好了：贴图与解好的时刻（调用方的时钟）
    Ready(Arc<Bitmap>, f64),
    /// 还在解（或这一帧刚记下要解）
    Loading,
    /// 解不了（坏图、手机上的视频）：画占位的样子
    Broken,
}

pub(crate) struct Thumbs {
    ready: HashMap<String, (Arc<Bitmap>, f64)>,
    broken: HashSet<String>,
    loading: HashSet<String>,
    want: RefCell<Vec<(String, AttachKind)>>,
    /// 缩略图长边最多多少设备像素
    edge: u32,
    max: usize,
}

impl Thumbs {
    pub(crate) fn new(edge: u32, max: usize) -> Self {
        Self { ready: HashMap::new(), broken: HashSet::new(), loading: HashSet::new(), want: RefCell::default(), edge, max }
    }

    /// 画的时候问：有就给，没有就记下这一帧画完要去解（只认图片与视频）
    pub(crate) fn get(&self, path: &str, kind: AttachKind) -> Thumb {
        if let Some((img, at)) = self.ready.get(path) {
            return Thumb::Ready(img.clone(), *at);
        }
        if self.broken.contains(path) || !matches!(kind, AttachKind::Image | AttachKind::Video) || path.is_empty() {
            return Thumb::Broken;
        }
        if !self.loading.contains(path) {
            let mut want = self.want.borrow_mut();
            if !want.iter().any(|(p, _)| p == path) {
                want.push((path.to_owned(), kind));
            }
        }
        Thumb::Loading
    }

    /// 解好了的贴图（已经显出来的那份），没有时为 None
    pub(crate) fn ready(&self, path: &str) -> Option<&Arc<Bitmap>> {
        self.ready.get(path).map(|r| &r.0)
    }

    /// 记下了还没交出去的
    pub(crate) fn wanting(&self) -> bool {
        !self.want.borrow().is_empty()
    }

    /// 这一帧记下的、还没在解的：交给后台去解，同时记作“在解”
    pub(crate) fn take_wants(&mut self) -> Vec<(String, AttachKind)> {
        let want = std::mem::take(&mut *self.want.borrow_mut());
        want.into_iter().filter(|(p, _)| !self.ready.contains_key(p) && !self.broken.contains(p) && self.loading.insert(p.clone())).collect()
    }

    /// 后台解好了（或解不了）。now 为调用方的时钟：图从这一刻起显出来
    pub(crate) fn done(&mut self, path: String, r: Result<Bitmap, String>, now: f64, fx: &mut Fx<World>) {
        self.loading.remove(&path);
        match r {
            Ok(img) => {
                if self.ready.len() >= self.max {
                    // 最早显出来的那张让位
                    if let Some(old) = self.ready.iter().min_by(|a, b| a.1 .1.total_cmp(&b.1 .1)).map(|(k, _)| k.clone()) {
                        self.forget(&old, fx);
                    }
                }
                self.ready.insert(path, (Arc::new(img), now));
            }
            Err(_) => {
                self.broken.insert(path);
            }
        }
    }

    /// 文件没了（附件删掉、发出去）：放掉贴图
    pub(crate) fn forget(&mut self, path: &str, fx: &mut Fx<World>) {
        if let Some((img, _)) = self.ready.remove(path) {
            fx.free_image(img);
        }
        self.broken.remove(path);
    }

    pub(crate) fn edge(&self) -> u32 {
        self.edge
    }
}

/// 在后台解一张缩略图：长边不超过 edge 设备像素。视频取首帧
pub(crate) fn decode(path: &str, kind: AttachKind, edge: u32) -> Result<Bitmap, String> {
    let p = std::path::Path::new(path);
    let image = if kind == AttachKind::Video { crate::media::video::grab_poster(p)? } else { crate::media::backdrop::decode_file(p)? };
    Ok(crate::media::backdrop::fit_image(&image, edge, edge))
}

/// 把 wants 交给后台去解，解好了在界面线程上交给 store（从世界里取那份 Thumbs 与此刻的时钟）。
/// 多份实例的（翻页时滑出去的旧对话各有一份）store 带上实例的编号；解好时那一份已经没了就算了
pub(crate) fn load<S>(fx: &mut Fx<World>, wants: Vec<(String, AttachKind)>, edge: u32, store: S)
where
    S: for<'x> Fn(&'x mut World) -> Option<(&'x mut Thumbs, f64)> + Copy + 'static,
{
    for (path, kind) in wants {
        let p = path.clone();
        let job = fx.bg(async move { decode(&p, kind, edge) });
        let post = fx.post();
        fx.spawn(async move {
            let r = job.await;
            post.send(move |w: &mut World, fx| {
                if let Some((thumbs, now)) = store(w) {
                    thumbs.done(path, r, now, fx);
                }
            });
        })
        .detach();
    }
}

/// 图由虚到实地显出来，按 cover 铺满 w×h、圆角 radius：模糊的一层淡去、σ 收小，清晰的一层同时淡入。k 为进度（0..1）
pub(crate) fn paint_reveal(pane: &mut Pane, b: Rect<Px>, image: &Arc<Bitmap>, radius: f32, k: f32) {
    let e = smootherstep(k.clamp(0.0, 1.0));
    let size = image.size();
    let uv = cover_uv([size.width as f32, size.height as f32], [b.width.0, b.height.0]);
    if e < 1.0 {
        // 模糊的那层整张画（模糊不带裁切），按 cover 放大到盖住这一块，裁掉框外的部分
        let (fw, fh) = (b.width / (uv[2] - uv[0]).max(1e-3), b.height / (uv[3] - uv[1]).max(1e-3));
        let over = Rect::new(Point::new(b.x - fw * uv[0], b.y - fh * uv[1]), Size::new(fw, fh));
        let sigma = REVEAL_BLUR * (1.0 - e) * (1.0 - e);
        pane.with_clip(b, |pane| {
            pane.with_opacity((1.0 - e).min(1.0), |pane| {
                let blur = SpriteBlur { sigma: Point::new(Px(sigma), Px(sigma)), gain: 1.0, fade: None };
                pane.draw_image_blurred(over, image.clone(), blur);
            });
        });
    }
    pane.with_opacity(e, |pane| {
        pane.draw_image(b, Radii::all(Px(radius)), image.clone(), uv, 1.0);
    });
}

/// 显出来的进度：从 at 起走 REVEAL_SEC。还没走完时调用方要下一帧
pub(crate) fn reveal_k(at: f64, now: f64) -> f32 {
    ((now - at) as f32 / REVEAL_SEC).clamp(0.0, 1.0)
}
