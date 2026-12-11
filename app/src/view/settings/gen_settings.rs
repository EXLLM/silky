//! 设置 → 能力 → 生成图片与视频：图片、视频各一段，开关打开后展开地址、Key、模型、尺寸（视频还有秒数），
//! 以及“由 AI 决定什么时候生成”。关掉它时每条回复都直接配上一张图 / 一段视频（见 tools::Syntax::gen_prompt 与 turn.rs）。
//!
//! 测试与搜索、语音合成的“测试”“试听”同一套：圆点泛着光晕、“连接中…”上扫着流光，结果回来时换字。
//! 图片的“试画”真的画一张（会按次计费），画好的小图由虚到实地显在状态下面；视频生成一次要几分钟、也贵，
//! 它的“测试”只列一次模型，看连不连得上、列表里有没有填的模型。
//!
//! 所有更改即时写入 Store

use std::sync::Arc;
use std::time::Instant;

use silky_flat::*;
use silky_flat::{block, col, row, ty, Edit, Skin, Type, Ui};

use super::services_panel::{hold_busy, one_line, Probe};
use super::settings_panel::SettingsPanel;
use crate::data::store::{AttachKind, GenModel, Store};
use crate::i18n::{tr, trf};
use crate::view::widgets::{ink::*, kit::*};
use crate::view::World;
use crate::view::widgets::icons::Icon;

/// 试画用的描述
const SAMPLE: &str = "一只橘猫趴在洒满阳光的窗台上打盹，水彩画风格，柔和的暖色调";
/// 试画的小图多高（逻辑像素）、多久显出来
const SAMPLE_PX: f32 = 96.0;
const SAMPLE_SEC: f32 = 0.7;

/// 图片或视频那一段的输入框与状态
struct Row {
    kind: AttachKind,
    /// 按 Field 的顺序
    fields: [Edit; 5],
    probe: Probe,
    task: Option<Task<()>>,
    /// 试画出来的小图与它显出来的时刻
    sample: Option<(Arc<Bitmap>, Instant)>,
}

pub(crate) struct GenUi {
    rows: [Row; 2],
}

fn of(kind: AttachKind, s: &crate::data::store::Settings) -> &GenModel {
    s.media_gen.of(kind)
}

impl GenUi {
    pub(crate) fn new(store: &crate::data::store::Settings) -> Self {
        let row = |kind: AttachKind| {
            let g = of(kind, store);
            let fields = [Edit::line(&g.url), Edit::secret(&g.key), Edit::line(&g.model), Edit::line(&g.size), Edit::line(&g.seconds)];
            Row { kind, fields, probe: Probe::Idle, task: None, sample: None }
        };
        Self { rows: [row(AttachKind::Image), row(AttachKind::Video)] }
    }
}

/// Row::fields 里的第几个
#[derive(Clone, Copy)]
enum Field {
    Url,
    Key,
    Model,
    Size,
    Seconds,
}

impl SettingsPanel {
    fn save_gen(&mut self, i: usize, store: &mut Store) {
        let r = &self.gen_ui.rows[i];
        let [url, key, model, size, seconds] = r.fields.each_ref().map(|f| f.text.trim().to_owned());
        let kind = r.kind;
        store.update_settings(|st| {
            let g = if kind == AttachKind::Video { &mut st.media_gen.video } else { &mut st.media_gen.image };
            (g.url, g.key, g.model, g.size, g.seconds) = (url, key, model, size, seconds);
        });
        let r = &mut self.gen_ui.rows[i];
        r.task = None;
        r.probe = Probe::Idle;
    }

    /// ai 为真时拨的是“由 AI 决定”，否则是这一段的总开关
    fn toggle_gen(&self, i: usize, ai: bool, store: &mut Store) {
        let kind = self.gen_ui.rows[i].kind;
        store.update_settings(|st| {
            let g = if kind == AttachKind::Video { &mut st.media_gen.video } else { &mut st.media_gen.image };
            let v = if ai { &mut g.ai_decides } else { &mut g.enabled };
            *v = !*v;
        });
    }

    /// 每点一次都从“连接中…”重新走一遍（同搜索的测试）
    fn test_gen(&mut self, i: usize, store: &Store, fx: &mut Fx<World>) {
        let s = store.settings.clone();
        let kind = self.gen_ui.rows[i].kind;
        // 试画是真的画一张、按次计费：画着的时候再点不重来。请求已经发出去，丢掉任务也拦不住对面接着画、接着计费，
        // 连点两下就成了两张的钱。视频的测试只列模型，照常每点一次重来一遍
        if kind != AttachKind::Video && self.gen_ui.rows[i].probe == Probe::Running {
            return;
        }
        let (url, key) = crate::ai::backend::gen_endpoint(&s, kind);
        let backend = self.backend.clone();
        let started = silky_flat::now();
        let post = fx.post();
        let task = fx.spawn(async move {
            let r: Result<(String, Option<Bitmap>), String> = if url.is_empty() {
                Err(tr("请先填写接口地址（或上面的 API 地址）").into())
            } else if kind == AttachKind::Video {
                let model = s.media_gen.video.model.trim().to_owned();
                let model = if model.is_empty() { "sora-2".to_owned() } else { model };
                backend.model_infos(&url, &key, s.protocol, crate::data::store::ApiKind::Auto).await.map(|list| {
                    let has = list.iter().any(|m| m.id == model);
                    let dt = started.elapsed().as_millis();
                    let tail = if list.is_empty() { String::new() } else if has { trf(" · 有 {}", &[&model]) } else { trf(" · 列表里没有 {}", &[&model]) };
                    (trf("已连接 · {} 个模型 · {} ms{}", &[&list.len(), &dt, &tail]), None)
                })
            } else {
                match crate::view::chat::media_gen::produce(&backend, &s, kind, SAMPLE, &post, |_, _| {}).await {
                    Ok(bytes) => {
                        let secs = started.elapsed().as_secs_f32();
                        post.bg(async move {
                            let dims = image::load_from_memory(&bytes).map(|i| (i.width(), i.height())).map_err(|e| trf("返回的不是图片：{}", &[&e]))?;
                            let thumb = crate::media::backdrop::fit_bytes(&bytes, 256, 256).ok();
                            Ok((trf("已连接 · 画好一张 {}×{} · {} 秒", &[&dims.0, &dims.1, &format!("{:.1}", secs)]), thumb))
                        })
                        .await
                    }
                    Err(e) => Err(e),
                }
            };
            hold_busy(started).await;
            post.send(move |w: &mut World, fx| {
                let row = &mut w.settings.gen_ui.rows[i];
                match r {
                    Ok((text, thumb)) => {
                        row.probe = Probe::Ok(text.into());
                        if let Some(t) = thumb {
                            if let Some((old, _)) = row.sample.replace((Arc::new(t), silky_flat::now())) {
                                fx.free_image(old);
                            }
                        }
                    }
                    Err(e) => row.probe = Probe::Failed(one_line(&e)),
                }
            });
        });
        let row = &mut self.gen_ui.rows[i];
        row.probe = Probe::Running;
        row.task = Some(task);
    }
}

fn entry(ui: &mut Ui<World>, kit: &Kit, r: &Row, i: usize, f: Field) {
    let video = r.kind == AttachKind::Video;
    let hint = match f {
        Field::Url => tr("留空则使用上面的 API 地址"),
        Field::Key => "sk-…",
        Field::Model => {
            if video { "sora-2" } else { "gpt-image-1" }
        }
        Field::Size => {
            if video { "1280x720" } else { "1024x1024" }
        }
        Field::Seconds => "4",
    };
    kit.field(ui, f as u64, &r.fields[f as usize], hint, move |w: &mut World| Some(&mut w.settings.gen_ui.rows[i].fields[f as usize]), |ui| ui.on_change(move |w, _| w.settings.save_gen(i, &mut w.store)));
}

pub(super) fn gen_card(w: &World, ui: &mut Ui<World>, kit: &Kit) {
    let (p, s) = (&w.settings, &w.store.settings);
    kit.card(ui, |ui| {
        kit.section(ui, Icon::Image, tr("生成图片与视频"));
        ui.text(&PLAIN, &HINT, tr("AI 写下画面的描述，程序交给这里的模型生成，显示在回复下方；生成好的图片会交回给 AI，开了多模态时它能直接看到"));
        for (i, r) in p.gen_ui.rows.iter().enumerate() {
            if i > 0 {
                ui.leaf(&DIVIDER[kit.lines()], 0);
            }
            ui.node(&SECTION, i as u64, |ui| gen_row(r, of(r.kind, s), i, ui, kit));
        }
    });
}

/// 图片（第 0 段）或视频的一段：总开关，打开后展开详细设置
fn gen_row(r: &Row, g: &GenModel, i: usize, ui: &mut Ui<World>, kit: &Kit) {
    let video = r.kind == AttachKind::Video;
    let (title, ai_label, ai_hint) = if video {
        (tr("生成视频"), tr("由 AI 决定什么时候生成"), tr("关掉后每条回复都直接配上一段视频（生成一次要几分钟，会按次计费）"))
    } else {
        (tr("生成图片"), tr("由 AI 决定什么时候画"), tr("关掉后每条回复都直接配上一张图；AI 漏写了就拿回复的正文去画"))
    };
    ui.node(&SPREAD, 0, |ui| {
        ui.text(&PLAIN, &TITLE, title);
        kit.toggle(ui, g.enabled, move |w, _| w.settings.toggle_gen(i, false, &mut w.store));
    });
    ui.fold(&FOLD, 0, g.enabled, |ui| {
        ui.node(&FOLDED, 0, |ui| {
            ui.text(&PLAIN, &SUB, if video { tr("接口地址（OpenAI 兼容的 /videos）") } else { tr("接口地址（OpenAI 兼容的 /images/generations）") });
            entry(ui, kit, r, i, Field::Url);
            ui.text(&PLAIN, &SUB, tr("API Key（地址留空时沿用聊天的 Key）"));
            entry(ui, kit, r, i, Field::Key);
            ui.node(&HALVES, 0, |ui| {
                let sizes = [(tr("模型"), Field::Model), (if video { tr("尺寸（宽x高）") } else { tr("尺寸") }, Field::Size), (tr("秒数"), Field::Seconds)];
                for (k, (label, f)) in sizes.into_iter().take(if video { 3 } else { 2 }).enumerate() {
                    ui.node(&HALF, k as u64, |ui| {
                        ui.text(&PLAIN, &SUB, label);
                        entry(ui, kit, r, i, f);
                    });
                }
            });
            ui.node(&AI_ROW, 0, |ui| {
                ui.text(&PLAIN, &ITEM, ai_label);
                kit.toggle(ui, g.ai_decides, move |w, _| w.settings.toggle_gen(i, true, &mut w.store));
            });
            let hint = if g.ai_decides { tr("AI 觉得需要时才写标记生成；标记的写法在“工具格式”里改") } else { ai_hint };
            ui.node(&PLAIN, 0, |ui| ui.swap(&PLAIN, &HINT, hint, false));
            let label = match (video, r.probe == Probe::Running) {
                (true, true) => tr("测试中…"),
                (true, false) => tr("测试"),
                (false, true) => tr("画图中…"),
                (false, false) => tr("试画"),
            };
            let idle = if g.url.trim().is_empty() { tr("沿用聊天的 API 地址，未测试") } else { tr("已配置，未测试") };
            kit.test_row(ui, &r.probe, idle, label, move |w, fx| w.settings.test_gen(i, &w.store, fx));
            if let Some((img, at)) = r.sample.clone().filter(|_| !video) {
                // 高固定，宽按图的比例。由虚到实地显出来
                let sz = img.size();
                let w = SAMPLE_PX * (sz.width.max(1) as f32 / sz.height.max(1) as f32).clamp(0.25, 4.0);
                let skin = ui.styled(block().size(w, SAMPLE_PX).appear());
                ui.draw(skin, 2, move |d, pane| {
                    let k = (silky_flat::now().saturating_duration_since(at).as_secs_f32() / SAMPLE_SEC).clamp(0.0, 1.0);
                    if k < 1.0 {
                        pane.request_frame();
                    }
                    crate::view::widgets::thumbs::paint_reveal(pane, d.bounds, &img, 14.0, k);
                });
            }
        });
    });
}

static SECTION: Skin = col().gap(10.0);
static DIVIDER: [Skin; 2] = [block(), block().border_t(1.0, LINE)];
static AI_ROW: Skin = row().center().between().gap(10.0);
static TITLE: Type = ty(12.5, TEXT).medium();
