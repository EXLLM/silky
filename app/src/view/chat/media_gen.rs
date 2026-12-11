//! 生成图片与视频：回复里的 `<image_start>描述<image_end>`、`<video_start>描述<video_end>`（见 tools.rs）交给设置里的
//! 图片 / 视频模型（OpenAI 兼容的 /images/generations 与 /videos，见 stream_pipe::media），生成好的文件存进附件目录，
//! 作为这条回复的附件（Attachment::gen 记着描述）显示在回复下方，下次请求时以程序通知的形式附给 AI（见 ChatView::reply_context）。
//!
//! 动画与设置里的连接同一套说法：
//! - 生成中：说明那一行图标轻轻呼吸，“正在生成图片…”上反复扫过流光，下面一块占位的框里状态圆点泛着光晕、读着秒；
//! - 生成好：说明换成“已生成图片 · 用时 N 秒”（旧字飘走、新字升起），占位框按图的比例平滑地长到图的高度，
//!   图由虚到实地显出来（模糊的一层淡去、清晰的一层淡入）；
//! - 失败：说明换成警示色的原因，占位框收起，旁边一个“重试”。
//!
//! 设置里关掉“由 AI 决定”时，AI 被要求每条回复都写一次标记；它漏写了，就拿这条回复的正文去生成（见 turn.rs 的 close_turn）。
//! 生成随消息走：消息删掉、被重试替换、切换对话时还没做完的生成一起取消

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use silky_flat::*;
use silky_flat::{block, col, row, ty, Ink, Paint, Skin, Type, Ui, Watch, ROUND};
use stream_pipe::media::{self, Media, VideoState};

use super::attach_card::{lined, picture, play_over};
use crate::ai::backend::{gen_endpoint, wire_for, Backend};
use crate::data::store::{attach_dir, create_private_dir, now_ms, AttachKind, Attachment, GenSettings, Settings, Store};
use crate::i18n::{t, tr, trf};
use crate::text::message::Message;
use crate::theme::Theme;
use crate::util::alpha_linear;
use crate::view::widgets::ink::{ACCENT, DANGER, LINE, MUTED, PRESSED, RING};
use crate::view::widgets::icons::{icon_shown, Icon};
use crate::view::widgets::motion::{breathing, pulse_phase, save_button, SaveSlot, Saves};
use crate::view::widgets::thumbs::{self, Thumb, Thumbs};
use crate::view::{fresh_id, ChatView, World};

/// 查一次视频任务的状态后隔多久再查
const POLL: Duration = Duration::from_secs(4);
/// 一个视频最多等多久
const VIDEO_DEADLINE: Duration = Duration::from_secs(30 * 60);
/// 查状态连着失败几次才算失败（网络抖一下不要紧）
const POLL_RETRIES: u32 = 3;
/// 正文拿去当描述时最多取多少字
const FALLBACK_CHARS: usize = 600;
/// 缩略图长边最多多少设备像素
const THUMB_EDGE: u32 = 900;
/// 缩略图最多留几张（贴图占显存）
const MAX_THUMBS: usize = 48;
/// 媒体框的宽度上限与圆角
const MEDIA_W: f32 = 360.0;
const MEDIA_MAX_H: f32 = 440.0;
const RADIUS: f32 = 14.0;

/// 一次还没做完（或失败了）的生成：挂在回复上，不保存
pub(crate) struct GenSlot {
    pub(crate) id: u64,
    pub(crate) kind: AttachKind,
    pub(crate) prompt: String,
    since: Instant,
    /// 视频任务报的进度（百分比）
    progress: Option<u8>,
    failed: Option<Str>,
    /// 丢掉即取消
    _task: Option<Task<()>>,
}

/// 生成好、存下来的文件，以及解码好的缩略图（图片才有）
struct Made {
    att: Attachment,
    thumb: Option<Bitmap>,
}

/// 附件的缩略图（生成的图片、视频的首帧，提问带的图片、视频，见 thumbs.rs）；生成好的图在本次运行里的用时
pub(crate) struct MediaCache {
    pub(crate) thumbs: Thumbs,
    /// 生成好的文件 → (生成时占位框的标识, 用时秒)：占位换成图时是同一个元素，高度、说明都接着变
    born: HashMap<String, (u64, u64)>,
}

impl Default for MediaCache {
    fn default() -> Self {
        Self { thumbs: Thumbs::new(THUMB_EDGE, MAX_THUMBS), born: HashMap::new() }
    }
}

impl MediaCache {
    fn key_of(&self, path: &str) -> u64 {
        self.born.get(path).map_or_else(
            || {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                path.hash(&mut h);
                h.finish()
            },
            |b| b.0,
        )
    }
}

/// 发给 AI 的说明里用原文，界面上显示时再过 tr
fn label(kind: AttachKind) -> &'static str {
    if kind == AttachKind::Video { t("视频") } else { t("图片") }
}

/// "1280x720" → 宽高比（宽 / 高）
fn aspect_of(size: &str) -> Option<f32> {
    let (w, h) = size.trim().split_once(['x', 'X', '*', '×'])?;
    let (w, h) = (w.trim().parse::<f32>().ok()?, h.trim().parse::<f32>().ok()?);
    (w > 0.0 && h > 0.0).then(|| (w / h).clamp(0.25, 4.0))
}

/// 媒体框的尺寸：宽不超过列宽的六成与 MEDIA_W，高不超过 MEDIA_MAX_H
fn frame(list_w: Option<f32>, aspect: f32) -> (f32, f32) {
    let w = list_w.map_or(MEDIA_W, |l| (l * 0.62).min(MEDIA_W)).max(120.0);
    let h = w / aspect;
    if h > MEDIA_MAX_H { (MEDIA_MAX_H * aspect, MEDIA_MAX_H) } else { (w, h) }
}

/// 正文拿去当描述（AI 漏写了标记，而设置要求每条回复都配图）
pub(in crate::view) fn fallback_prompt(kind: AttachKind, text: &str) -> Option<String> {
    let body = crate::text::markdown::strip_think(text);
    let flat: String = body.split_whitespace().collect::<Vec<_>>().join(" ");
    let flat: String = flat.chars().take(FALLBACK_CHARS).collect();
    (!flat.trim().is_empty()).then(|| format!("为下面这段内容配一{}：{flat}", if kind == AttachKind::Video { "段视频" } else { "张图" }))
}

/// 交回给 AI 的通知：它生成了什么（图本身按多模态的设置附上，见 ChatView::reply_context）
pub(in crate::view) fn made_note(a: &Attachment) -> String {
    let what = label(a.kind);
    let desc: String = a.gen.chars().take(300).collect();
    format!("{} 你刚才生成的{what}已经显示在你的回复下方（描述：「{desc}」）。", crate::ai::tools::note_head())
}

async fn fetch(backend: &Backend, what: &str, job: anyhow::Result<stream_pipe::client::HttpJob>) -> Result<Vec<u8>, String> {
    let reply = backend.http(job).await?;
    media::take_bytes(what, reply).map_err(|e| format!("{e:#}"))
}

/// 向图片 / 视频模型要一份结果的原始字节。视频按任务轮询，进度报给 progress
pub(in crate::view) async fn produce(
    backend: &Backend,
    s: &Settings,
    kind: AttachKind,
    prompt: &str,
    post: &Post<World>,
    mut progress: impl FnMut(u8, &Post<World>),
) -> Result<Vec<u8>, String> {
    let (url, key) = gen_endpoint(s, kind);
    let g = s.media_gen.of(kind);
    let wire = wire_for(s.protocol, true);
    let err = |e: anyhow::Error| format!("{e:#}");
    if kind != AttachKind::Video {
        let reply = backend.http(media::image_job(&url, &key, &g.model, prompt, &g.size, wire)).await?;
        return match media::parse_image(&reply).map_err(err)? {
            Media::Bytes(b) => Ok(b),
            Media::Url(u) => fetch(backend, tr("下载图片"), media::download_job(&u, media::MAX_IMAGE_BYTES, wire)).await,
        };
    }
    let reply = backend.http(media::video_job(&url, &key, &g.model, prompt, &g.size, &g.seconds, wire)).await?;
    let (id, mut state) = media::parse_video(&reply).map_err(err)?;
    let deadline = Instant::now() + VIDEO_DEADLINE;
    let mut misses = 0;
    loop {
        match state {
            VideoState::Done(Some(u)) => {
                return fetch(backend, tr("下载视频"), media::download_job(&u, media::MAX_VIDEO_BYTES, wire)).await
            }
            VideoState::Done(None) => return fetch(backend, tr("下载视频"), media::video_content_job(&url, &key, &id, wire)).await,
            VideoState::Failed(e) => return Err(e),
            VideoState::Working(p) => {
                if let Some(p) = p {
                    progress(p, post);
                }
                if Instant::now() > deadline {
                    return Err(trf("等了 {} 分钟还没做好", &[&(VIDEO_DEADLINE.as_secs() / 60)]));
                }
                silky_flat::Timer::after(POLL).await;
                let next = match backend.http(media::video_status_job(&url, &key, &id, wire)).await {
                    Ok(r) => media::parse_video(&r).map_err(err),
                    Err(e) => Err(e),
                };
                state = match next {
                    Ok((_, s)) => {
                        misses = 0;
                        s
                    }
                    Err(e) if misses + 1 >= POLL_RETRIES => return Err(e),
                    Err(_) => {
                        misses += 1;
                        VideoState::Working(None)
                    }
                };
            }
        }
    }
}

/// 存进附件目录：图片顺便解码出尺寸与缩略图（解不开就不是图片），视频按文件头认格式
fn save(kind: AttachKind, prompt: &str, bytes: &[u8], stamp: u64, slot: u64) -> Result<Made, String> {
    let fallback = if kind == AttachKind::Video { ("video/mp4", "mp4") } else { ("image/png", "png") };
    let (mime, ext) = media::sniff(bytes, fallback);
    let (w, h, thumb) = if kind == AttachKind::Video {
        if !mime.starts_with("video/") {
            return Err(tr("返回的不是视频").into());
        }
        (0, 0, None)
    } else {
        let img = image::load_from_memory(bytes).map_err(|e| trf("返回的不是图片：{}", &[&e]))?;
        let thumb = crate::media::backdrop::fit_bytes(bytes, THUMB_EDGE, THUMB_EDGE).ok();
        (img.width(), img.height(), thumb)
    };
    let dir = attach_dir().ok_or(tr("没有可写的数据目录"))?;
    create_private_dir(&dir).map_err(|e| trf("建不了目录：{}", &[&e]))?;
    let path = dir.join(format!("gen-{stamp}-{slot}.{ext}"));
    std::fs::write(&path, bytes).map_err(|e| trf("写入失败：{}", &[&e]))?;
    let att = Attachment {
        name: format!("生成的{}.{ext}", label(kind)),
        path: path.to_string_lossy().into_owned(),
        mime: mime.to_owned(),
        kind,
        size: bytes.len() as u64,
        note: String::new(),
        gen: prompt.to_owned(),
        w,
        h,
    };
    Ok(Made { att, thumb })
}

impl ChatView {
    /// 开始一次生成，返回挂到回复上的占位（调用方放进那条消息的 gens）
    pub(in crate::view) fn start_gen(&mut self, msg: u64, kind: AttachKind, prompt: String, store: &Store, fx: &mut Fx<World>) -> GenSlot {
        let id = fresh_id();
        let task = self.spawn_gen(msg, id, kind, prompt.clone(), store, fx);
        GenSlot { id, kind, prompt, since: silky_flat::now(), progress: None, failed: None, _task: Some(task) }
    }

    fn spawn_gen(&mut self, msg: u64, slot: u64, kind: AttachKind, prompt: String, store: &Store, fx: &mut Fx<World>) -> Task<()> {
        let settings = store.settings.clone();
        let backend = self.backend.clone();
        let cid = self.id;
        let post = fx.post();
        fx.spawn(async move {
            let report = move |p: u8, post: &Post<World>| {
                post.send(move |w: &mut World, _| {
                    if let Some(v) = w.chat_by_id_mut(cid) {
                        v.gen_progress(msg, slot, p);
                    }
                });
            };
            let made = match produce(&backend, &settings, kind, &prompt, &post, report).await {
                Ok(bytes) => post.bg(async move { save(kind, &prompt, &bytes, now_ms(), slot) }).await,
                Err(e) => Err(e),
            };
            post.send(move |w: &mut World, fx| {
                if let Some((v, store)) = w.chat_with_store(cid) {
                    v.gen_done(msg, slot, made, store, fx);
                }
            });
        })
    }

    fn slot_mut(&mut self, msg: u64, slot: u64) -> Option<&mut GenSlot> {
        self.messages.iter_mut().find(|m| m.id == msg)?.gens.iter_mut().find(|g| g.id == slot)
    }

    fn gen_progress(&mut self, msg: u64, slot: u64, p: u8) {
        if let Some(g) = self.slot_mut(msg, slot) {
            g.progress = Some(p);
        }
    }

    fn gen_done(&mut self, msg: u64, slot: u64, made: Result<Made, String>, store: &mut Store, fx: &mut Fx<World>) {
        let now = crate::motion::spring::now();
        // 正在收起的也算没了：收起开始时它的附件已经交给 orphans，这时挂上去的文件随消息一起丢掉，就再没人删
        let Some(m) = self.messages.iter_mut().find(|m| m.id == msg && m.collapse.is_none()) else {
            // 消息已经没了：文件也不要了
            if let Ok(made) = made {
                self.orphans.push(made.att);
            }
            return;
        };
        let Some(i) = m.gens.iter().position(|g| g.id == slot) else { return;
        };
        match made {
            Ok(made) => {
                let g = m.gens.remove(i);
                let took = g.since.elapsed().as_secs();
                let path = made.att.path.clone();
                m.attachments.push(made.att);
                self.media.born.insert(path.clone(), (slot, took));
                if let Some(t) = made.thumb {
                    self.media.thumbs.done(path, Ok(t), now, fx);
                }
                self.persist(store);
            }
            Err(e) => {
                let g = &mut m.gens[i];
                g.failed = Some(crate::view::settings::services_panel::one_line(&e));
                g._task = None;
            }
        }
    }

    /// 失败的那一次照原样再来
    fn retry_gen(&mut self, msg: u64, slot: u64, store: &Store, fx: &mut Fx<World>) {
        let Some(g) = self.slot_mut(msg, slot) else { return;
        };
        let (kind, prompt) = (g.kind, g.prompt.clone());
        let task = self.spawn_gen(msg, slot, kind, prompt, store, fx);
        if let Some(g) = self.slot_mut(msg, slot) {
            g.failed = None;
            g.progress = None;
            g.since = silky_flat::now();
            g._task = Some(task);
        }
    }

    /// 上一帧画到了、还没有缩略图的图、视频：在后台解码、取首帧（见 thumbs.rs）
    /// 输入框上方加了附件：消息里用的那份缩略图（比输入框上方的大）先在后台解好，发出去时附件马上就能出来，
    /// 不用等着解图（见 render_attachments）。拿掉的附件放掉它
    pub(in crate::view) fn prefetch_thumbs(&mut self, atts: &[Attachment], fx: &mut Fx<World>) {
        for a in atts {
            let _ = self.media.thumbs.get(&a.path, a.kind);
        }
        self.load_thumbs(fx);
    }

    pub(in crate::view) fn forget_thumb(&mut self, path: &str, fx: &mut Fx<World>) {
        self.media.thumbs.forget(path, fx);
    }

    pub(in crate::view) fn load_thumbs(&mut self, fx: &mut Fx<World>) {
        let wants = self.media.thumbs.take_wants();
        let (edge, cid) = (self.media.thumbs.edge(), self.id);
        thumbs::load(fx, wants, edge, move |w| w.chat_by_id_mut(cid).map(|v| (&mut v.media.thumbs, crate::motion::spring::now())));
    }

    /// 点附件（生成的、提问带的）：图片放大预览，文字看源码，视频交给系统的播放器，PDF 交给浏览器
    pub(in crate::view) fn open_media(&mut self, msg: u64, k: usize, fx: &mut Fx<World>) {
        let Some(a) = self.messages.iter().find(|m| m.id == msg).and_then(|m| m.attachments.get(k)).cloned() else { return;
        };
        if matches!(a.kind, AttachKind::Video | AttachKind::Audio) {
            if !fx.open_file(std::path::Path::new(&a.path)) {
                self.note_by_id(msg, Some(tr("这台设备上打不开视频，可以保存下来再看").into()));
            }
            return;
        }
        let path = a.path.clone();
        let job = fx.bg(async move { std::fs::read(&path).map_err(|e| e.to_string()) });
        let cid = self.id;
        let post = fx.post();
        fx.spawn(async move {
            let r = job.await;
            post.send(move |w: &mut World, fx| {
                let Some(v) = w.chat_by_id_mut(cid) else { return;
                };
                match r {
                    Ok(bytes) => {
                        let name = a.name.clone();
                        v.to_root(fx, move |w, fx| w.preview_file(&name, &bytes, fx));
                    }
                    Err(e) => v.note_by_id(msg, Some(trf("打不开：{}", &[&e]).into())),
                }
            });
        })
        .detach();
    }

    /// 存一份进下载目录（与回复里输出的文件同一个按钮，见 save_bytes）
    fn save_media(&mut self, msg: u64, k: usize, fx: &mut Fx<World>) {
        let Some(a) = self.messages.iter().find(|m| m.id == msg).and_then(|m| m.attachments.get(k)).cloned() else { return;
        };
        let path = a.path.clone();
        let job = fx.bg(async move { std::fs::read(&path).map_err(|e| trf("读取失败：{}", &[&e])) });
        let cid = self.id;
        let post = fx.post();
        fx.spawn(async move {
            let bytes = job.await;
            post.send(move |w: &mut World, fx| {
                if let Some(v) = w.chat_by_id_mut(cid) {
                    v.save_bytes(msg, a.name.clone(), bytes, SaveSlot::Media(msg, k), fx);
                }
            });
        })
        .detach();
    }
}

/// 回复下方的生成结果：生成中的占位、生成好的图片与视频、失败的原因
pub(in crate::view) fn write(ui: &mut Ui<World>, chat: u64, theme: &Theme, media: &MediaCache, saves: &Saves, settings: &GenSettings, m: &Message, list_w: Option<f32>, time: &Rc<Cell<f64>>) {
    let made = || m.attachments.iter().enumerate().filter(|(_, a)| !a.gen.is_empty());
    if made().next().is_none() && m.gens.is_empty() {
        return;
    }
    let msg = m.id;
    ui.node(&RESULTS, 30, |ui| {
        for (k, a) in made() {
            let aspect = if a.w > 0 && a.h > 0 { (a.w as f32 / a.h as f32).clamp(0.25, 4.0) } else if a.kind == AttachKind::Video { aspect_of(&settings.video.size).unwrap_or(16.0 / 9.0) } else { 1.0 };
            let (w, h) = frame(list_w, aspect);
            let caption = match media.born.get(&a.path) {
                Some(b) => trf("已生成{} · 用时 {} 秒", &[&tr(label(a.kind)), &b.1]),
                None => trf("生成的{}", &[&tr(label(a.kind))]),
            };
            ui.node(&RESULT, media.key_of(&a.path), |ui| {
                ui.node(&HEAD_ROW, 0, |ui| {
                    said(ui, theme, a.kind, &caption, false, false);
                    ui.node(&ACTION, 2, |ui| {
                        ui.node(&SAVE, 0, |ui| {
                            ui.on_press(move |w, fx| {
                                if let Some(c) = w.chat_by_id_mut(chat) {
                                    c.save_media(msg, k, fx);
                                }
                            });
                            save_button(ui, SaveSlot::Media(msg, k), saves.state(SaveSlot::Media(msg, k)), theme, theme.accent);
                        });
                    });
                });
                // 视频画首帧，上面一个播放的圆钮；取不到首帧（手机上没有 FFmpeg）时是深色的框
                ui.node(&OPENS, 1, |ui| {
                    ui.on_press(move |w, fx| {
                        if let Some(c) = w.chat_by_id_mut(chat) {
                            c.open_media(msg, k, fx);
                        }
                    });
                    let size = ui.styled(block().size(w, h));
                    match media.thumbs.get(&a.path, a.kind) {
                        Thumb::Ready(img, at) => ui.node(size, 0, |ui| {
                            picture(ui, img, at, RADIUS, Some(time));
                            if a.kind == AttachKind::Video {
                                play_over(ui, 46.0);
                            }
                        }),
                        Thumb::Broken if a.kind == AttachKind::Video => video_card(ui, theme, w, h),
                        Thumb::Broken | Thumb::Loading => placeholder(ui, theme, w, h, None),
                    }
                });
            });
        }
        for g in &m.gens {
            let slot = g.id;
            let aspect = aspect_of(&settings.of(g.kind).size).unwrap_or(if g.kind == AttachKind::Video { 16.0 / 9.0 } else { 1.0 });
            let (w, h) = frame(list_w, aspect);
            ui.node(&RESULT, slot, |ui| match &g.failed {
                None => {
                    ui.node(&HEAD_ROW, 0, |ui| said(ui, theme, g.kind, &trf("正在生成{}…", &[&tr(label(g.kind))]), true, false));
                    // 读秒：过一秒重写一遍
                    let (since, secs) = (g.since, g.since.elapsed().as_secs());
                    ui.watch(move |_| if since.elapsed().as_secs() == secs { Watch::Moving } else { Watch::Rewrite });
                    let detail = match g.progress {
                        Some(p) => trf("{}% · {} 秒", &[&p, &secs]),
                        None => trf("{} 秒", &[&secs]),
                    };
                    ui.node(&OPENS_NOT, 1, |ui| placeholder(ui, theme, w, h, Some(&detail)));
                }
                Some(e) => ui.node(&HEAD_ROW, 0, |ui| {
                    said(ui, theme, g.kind, &trf("{}生成失败：{}", &[&tr(label(g.kind)), &e]), false, true);
                    ui.node(&ACTION, 2, |ui| {
                        ui.node(&RETRY, 0, |ui| {
                            ui.on_press(move |w, fx| {
                                if let Some((c, store)) = w.chat_with_store(chat) {
                                    c.retry_gen(msg, slot, store, fx);
                                }
                            });
                            ui.text(&PLAIN, &RETRY_TEXT, tr("重试"));
                        });
                    });
                }),
            });
        }
    });
}

/// 一项生成结果上面的一行说明（与回复上方联网搜索的说明同一个样子），说明的字旧的飘走、新的升起
fn said(ui: &mut Ui<World>, theme: &Theme, kind: AttachKind, caption: &str, busy: bool, failed: bool) {
    let glyph = if kind == AttachKind::Video { Icon::Play } else { Icon::Image };
    let (ink, color) = if failed { (DANGER, theme.danger) } else { (MUTED, theme.muted) };
    ui.node(&GLYPH_BOX, 0, |ui| breathing(ui, &GLYPH, glyph, ink, color, busy));
    ui.node(&CAPTION, 1, |ui| ui.swap_in(&PLAIN, &CAPTION_TEXT[usize::from(failed)], caption, busy));
}

/// 生成中的占位框：浅底、细边，中间一个泛着光晕的状态圆点与读秒（同设置里“连接中…”的圆点）
fn placeholder(ui: &mut Ui<World>, theme: &Theme, w: f32, h: f32, detail: Option<&str>) {
    let fill = ui.ink(alpha_linear(theme.hover, theme.hover.a.max(0.5)));
    let base = col().size(w, h).round(RADIUS).center().middle().gap(8.0);
    let Some(detail) = detail else {
        let s = ui.styled(base.fill(fill).border(1.0, LINE));
        return ui.leaf(s, 2);
    };
    let s = ui.styled(base.fill(fill).border(1.0, Ink::NONE));
    ui.node(s, 2, |ui| {
        // 边框随圆点的节奏轻轻明暗
        let accent = theme.accent;
        ui.draw(&OUTLINE, 0, move |d, w| {
            let p = pulse_phase(silky_flat::now());
            let edge = alpha_linear(accent, 0.18 + 0.22 * (0.5 + 0.5 * (p * std::f32::consts::TAU).cos()));
            w.draw_slab(Slab::new(d.bounds).radii(Radii::all(Px(RADIUS))).rim(Px(1.0)).rim_color(edge));
        });
        ui.node(&DOT, 1, |ui| ui.node(&DOT_RING, 0, |ui| ui.pulse()));
        ui.swap(&PLAIN, &SECS, detail, true);
    });
}

/// 生成好的视频取不到首帧时：深色的框，中间一个播放的三角，点一下交给系统的播放器
fn video_card(ui: &mut Ui<World>, theme: &Theme, w: f32, h: f32) {
    let (fill, disc, play, text) = (ui.ink(hsl(0.0, 0.0, 0.08, 1.0)), ui.ink(hsl(0.0, 0.0, 1.0, 0.16)), ui.ink(hsl(0.0, 0.0, 1.0, 0.92)), ui.ink(hsl(0.0, 0.0, 1.0, 0.7)));
    let s = lined(ui, col().size(w, h).round(RADIUS).center().middle().gap(8.0).fill(fill), theme.line);
    let (s, disc) = (ui.styled(s), ui.styled(DISC.fill(disc)));
    ui.node(s, 3, |ui| {
        ui.node(disc, 0, |ui| {
            if icon_shown(Icon::Play) {
                ui.icon(&PLAY, Icon::Play as u32, play);
            }
        });
        ui.text_ink(&PLAIN, &HINT, tr("点击播放"), text);
    });
}

static PLAIN: Skin = block();
static RESULTS: Skin = col().margin_t(8.0).gap(10.0);
/// 占位换成图、生成失败收起时高度都平滑地变
static RESULT: Skin = block().appear().smooth();
static HEAD_ROW: Skin = row().center().gap(6.0);
static GLYPH_BOX: Skin = block().fixed();
static GLYPH: Skin = block().size(13.0, 13.0).fixed();
static CAPTION: Skin = block().min_w(0.0);
static CAPTION_TEXT: [Type; 2] = {
    const T: Type = ty(12.0, MUTED).line(16.0);
    [T, T.ink(DANGER)]
};
static ACTION: Skin = block().fixed().margin_l(4.0);
static PRESS: Paint = Paint { fill: PRESSED, ..Paint::NONE };
static SAVE: Skin = row().center().gap(4.0).pointer().press(&PRESS);
static RETRY: Skin = block().pointer().press(&PRESS);
static RETRY_TEXT: Type = ty(12.0, ACCENT).line(16.0);
static OPENS: Skin = block().margin_t(6.0).pointer();
static OPENS_NOT: Skin = block().margin_t(6.0);
/// 边框外缘：绝对定位从边框内侧算起
static OUTLINE: Skin = block().inset(-1.0);
static DOT: Skin = block().fixed().size(10.0, 10.0).round(ROUND).fill(ACCENT);
static DOT_RING: Skin = silky_flat::cover().round(ROUND).fill(RING);
static SECS: Type = ty(12.0, MUTED);
const DISC: Skin = row().size(46.0, 46.0).round(ROUND).center().middle();
static PLAY: Skin = block().size(22.0, 22.0).fixed();
static HINT: Type = ty(12.0, MUTED);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_fit_the_column() {
        assert_eq!(aspect_of("1280x720"), Some(1280.0 / 720.0));
        assert_eq!(aspect_of(" 1024 × 1536 "), Some(1024.0 / 1536.0));
        assert!(aspect_of("auto").is_none() && aspect_of("0x5").is_none());
        let (w, h) = frame(Some(1000.0), 1.0);
        assert_eq!((w, h), (MEDIA_W, MEDIA_W));
        let (w, h) = frame(Some(400.0), 0.5);
        assert!(h <= MEDIA_MAX_H && (w / h - 0.5).abs() < 1e-3, "竖图按高度封顶，比例不变");
    }

    #[test]
    fn fallback_prompt_uses_the_reply_body() {
        let p = fallback_prompt(AttachKind::Image, "<think>想想</think>今天\n天气  很好").unwrap();
        assert!(p.ends_with("今天 天气 很好") && !p.contains("想想"), "{p}");
        assert!(fallback_prompt(AttachKind::Image, "<think>只有思考</think>  ").is_none());
    }

    #[test]
    fn generated_files_are_saved_and_checked() {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(8, 4).write_to(&mut png, image::ImageFormat::Png).unwrap();
        assert!(save(AttachKind::Image, "p", b"not an image", 1, 1).is_err());
        assert!(save(AttachKind::Video, "p", b"\x89PNG", 1, 1).is_err(), "说是视频、其实是图片");
        assert_eq!(media::sniff(png.get_ref(), ("", "")), ("image/png", "png"));
    }
}
