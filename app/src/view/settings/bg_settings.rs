//! 设置抽屉里的“背景”卡片：普通对话页、设置、对话管理各自导入一张背景图或一段视频。
//! 导入与视觉小说的背景同一套（见 backdrop.rs、video.rs）：系统的文件选择框选文件，在后台校验、缩小（视频取首帧作封面），
//! 复制进数据目录，换掉、移除时一并删掉复制品。更改即时写入 Store

use std::path::PathBuf;
use std::sync::Arc;

use silky_flat::*;
use silky_flat::{block, col, cover, row, Skin, Type, Ui};

use super::services_panel::one_line;
use super::settings_panel::SettingsPanel;
use crate::data::store::{background_dir, now_ms, BgPage, Store};
use crate::i18n::{tr, trf};
use crate::media::backdrop::{self, Imported};
use crate::theme::look;
use crate::view::widgets::{ink::*, kit::*};
use crate::view::vn::{Backdrop, BgFrame, Source};
use crate::view::widgets::drawer::DRAWER_EASE;
use crate::view::widgets::icons::{icon_shown, Icon};
use crate::view::World;

/// 换图过渡里图最糊的时候的 σ（逻辑像素）：滑进来的新图从这么糊变清，底下的旧图糊到这么糊
const SWAP_BLUR: f32 = 18.0;
/// 旧图在新图底下暗下去多少（与抽屉打开时的遮罩一个意思）
const SWAP_DIM: f32 = 0.12;
/// 新图刚探出来的那一段淡入：前缘不是一下子冒出一条硬边
const SWAP_FADE_IN: f32 = 0.25;

/// 盖在此前画好的那一块（b）上的模糊（σ 逻辑像素）与遮罩。窗口画面不能拷贝的环境里不做
/// 只盖从左缘起 from 到右缘的那一段；from 大于 0 时（滑动着的图）往左多盖 2σ，图的前缘也跟着糊，不是一条硬边
fn blur_over(w: &mut Pane, b: Rect<Px>, from: f32, sigma: f32, dim: f32) {
    if !silky_flat::renderer::backdrop_supported() || (sigma <= 0.3 && dim <= 0.004) {
        return;
    }
    let from = if from > 0.0 { (from - 2.0 * sigma).max(0.0) } else { 0.0 };
    let draw = crate::gpu::Backdrop::new(sigma * w.scale_factor(), 1.0, [0.0, 0.0, 0.0, dim]);
    let at = Rect::spanning(Point::new(b.left() + Px(from), b.top()), b.bottom_right());
    w.draw_custom(w.snap_rect(at), Arc::new(draw));
}

/// 页面背景（或设置里的预览）这一帧的几层，铺满 b：平常就是一张图；换图时新图像设置抽屉那样从右边滑进来、由糊变清，
/// 旧图留在原处、暗一点、渐渐糊掉；移除时旧图往右滑走、渐渐糊掉。alpha 为整体的不透明度，
/// blur 为要不要模糊（预览那么小用不着）
pub(crate) fn paint_frame(w: &mut Pane, frame: BgFrame, b: Rect<Px>, radius: f32, alpha: f32, blur: bool) {
    let bw = f32::from(b.width);
    let over = |w: &mut Pane, from: f32, sigma: f32, dim: f32| {
        if blur {
            blur_over(w, b, from, sigma, dim);
        }
    };
    match frame {
        BgFrame::Still(image, fade) => paint_cover(w, image, b, radius, fade * alpha),
        BgFrame::Swap { new, old, t, out } => {
            let e = DRAWER_EASE.eval(t.clamp(0.0, 1.0));
            if out {
                // 移除：旧图往右滑走，越走越糊、越淡
                if let Some(old) = old.filter(|_| e < 1.0) {
                    paint_part(w, old, b, e, 0.0, 1.0 - e, radius, alpha * (1.0 - 0.5 * e));
                    over(w, e * bw, SWAP_BLUR * e, 0.0);
                }
                return;
            }
            if let Some(old) = old {
                paint_part(w, old, b, 0.0, 0.0, 1.0, radius, alpha);
                over(w, 0.0, SWAP_BLUR * e, SWAP_DIM * e * alpha);
            }
            if let Some(new) = new.filter(|_| e > 0.0) {
                paint_part(w, new, b, 1.0 - e, 0.0, e, radius, alpha * (t / SWAP_FADE_IN).min(1.0));
                over(w, (1.0 - e) * bw, SWAP_BLUR * (1.0 - e), 0.0);
            }
        }
    }
}

/// 三个页面的背景图（根视图绘制，设置里预览），按 BgPage 的顺序
pub(crate) type Backgrounds = [Backdrop; BgPage::ALL.len()];

#[derive(Default)]
pub(crate) struct BgUi {
    importing: [bool; BgPage::ALL.len()],
    error: [Option<Str>; BgPage::ALL.len()],
    /// 等文件选择框的结果、后台导入：分开存，前者完成时要启动后者
    _pick: [Option<Task<()>>; BgPage::ALL.len()],
    _task: [Option<Task<()>>; BgPage::ALL.len()],
}

fn remove_replaced(old: String, fx: &mut Fx<World>) {
    let Some(dir) = background_dir().filter(|_| !old.is_empty()) else { return;
    };
    let path = PathBuf::from(old);
    if backdrop::owned(&path, &dir) {
        fx.bg(async move {
            // 背景光影估好的深度图、视频的封面跟着删（见 bg_light.rs、video.rs）
            super::bg_light::remove_depth(&path);
            if crate::media::video::is_video(&path) {
                let _ = std::fs::remove_file(crate::media::video::poster_path(&path));
            }
            let _ = std::fs::remove_file(path);
        })
        .detach();
    }
}

impl SettingsPanel {
    /// 弹出系统的文件选择框，选中后导入
    fn pick_background(w: &mut World, page: BgPage, fx: &mut Fx<World>) {
        let i = page as usize;
        if w.settings.bg_ui.importing[i] {
            return;
        }
        let picked = crate::view::pick_image(tr("导入"), fx);
        let ui = &mut w.settings.bg_ui;
        ui.importing[i] = true;
        ui.error[i] = None;
        let post = fx.post();
        ui._pick[i] = Some(fx.spawn(async move {
            let path = match picked.await {
                Ok(Some(paths)) => paths.into_iter().next(),
                Err(e) => {
                    let msg = one_line(&trf("无法打开文件选择框：{}", &[&format!("{:#}", e)]));
                    post.send(move |w: &mut World, _| {
                        let ui = &mut w.settings.bg_ui;
                        ui.importing[i] = false;
                        ui.error[i] = Some(msg);
                    });
                    return;
                }
                // 取消了选择
                _ => None,
            };
            post.send(move |w: &mut World, fx| match path {
                Some(path) => Self::import_page_background(w, page, path, fx),
                None => w.settings.bg_ui.importing[i] = false,
            });
        }));
    }

    /// 在后台解码校验 path 并复制进数据目录，成功后换上
    pub(in crate::view) fn import_page_background(w: &mut World, page: BgPage, path: PathBuf, fx: &mut Fx<World>) {
        let i = page as usize;
        let ui = &mut w.settings.bg_ui;
        let Some(dir) = background_dir() else {
            ui.importing[i] = false;
            ui.error[i] = Some(tr("这台设备上没有可写的数据目录，无法导入").into());
            return;
        };
        ui.importing[i] = true;
        ui.error[i] = None;
        // 文件名带上页面：几个页面的复制品各是各的，换掉一个不会删到别的。bg- 开头才算本程序导入的（见 backdrop::owned）
        let stem = format!("bg-{page:?}-{}", now_ms()).to_lowercase();
        let job = fx.bg(async move { backdrop::import_media(&path, &dir, &stem) });
        let post = fx.post();
        ui._task[i] = Some(fx.spawn(async move {
            let r = job.await;
            post.send(move |w: &mut World, fx| {
                w.settings.bg_ui.importing[i] = false;
                match r {
                    Ok(imp) => Self::apply_page_background(w, page, imp, fx),
                    Err(e) => w.settings.bg_ui.error[i] = Some(one_line(&e)),
                }
            });
        }));
    }

    fn apply_page_background(w: &mut World, page: BgPage, imp: Imported, fx: &mut Fx<World>) {
        let path = imp.path.to_string_lossy().into_owned();
        let old = Self::set_page_background(page, path.clone(), &mut w.store);
        w.backgrounds[page as usize].set_decoded(path, imp.image, fx);
        remove_replaced(old, fx);
    }

    fn clear_page_background(w: &mut World, page: BgPage, fx: &mut Fx<World>) {
        w.settings.bg_ui.error[page as usize] = None;
        let old = Self::set_page_background(page, String::new(), &mut w.store);
        w.backgrounds[page as usize].load("", fx);
        remove_replaced(old, fx);
    }

    /// 写进设置，返回换下来的路径
    fn set_page_background(page: BgPage, path: String, store: &mut Store) -> String {
        let old = store.settings.backgrounds.path(page).to_owned();
        store.update_settings(|st| *st.backgrounds.path_mut(page) = path);
        old
    }
}

/// 滑动着的图露出的那一段：铺满 b 的图（按 cover 居中裁掉多出的部分）横向 u0..u1 那一截，画在从左缘起 from（占宽度的比例）到右缘的地方
#[allow(clippy::too_many_arguments)]
fn paint_part(w: &mut Pane, image: Arc<Bitmap>, b: Rect<Px>, from: f32, u0: f32, u1: f32, radius: f32, alpha: f32) {
    let (bw, bh) = (f32::from(b.width), f32::from(b.height));
    let sz = image.size();
    let [x0, y0, x1, y1] = cover_uv([sz.width as f32, sz.height as f32], [bw, bh]);
    let u = |t: f32| x0 + (x1 - x0) * t;
    let r = Rect::new(Point::new(b.x + Px(from * bw), b.y), Size::new(Px((1.0 - from) * bw), b.height));
    let corners = Radii::all(Px(radius)).clamped_to(r.size());
    let fitted = w.snap_rect(r);
    w.with_opacity(alpha, |w| {
        w.with_clip(r, |w| {
            w.draw_image(fitted, corners, image, [u(u0), y0, u(u1), y1], 1.0);
        });
    });
}

pub(super) fn bg_card(w: &World, ui: &mut Ui<World>, kit: &Kit) {
    kit.card(ui, |ui| {
        kit.section(ui, Icon::Image, tr("背景"));
        for (i, page) in BgPage::ALL.into_iter().enumerate() {
            if i > 0 && kit.lines() == 1 {
                ui.leaf(&RULE, i as u64);
            }
            ui.node(&ROW_BOX, i as u64, |ui| bg_row(w, page, ui, kit));
        }
        // 手机上没有 FFmpeg，视频背景放不了（见 video.rs 的 spawn_error）
        let note = if crate::MOBILE {
            tr("铺满整个页面，多出的部分居中裁掉，复制一份到本机保存。可导入 PNG / JPEG / WebP / GIF / BMP 图片")
        } else {
            tr("铺满整个页面，多出的部分居中裁掉，复制一份到本机保存。图片可导入 PNG / JPEG / WebP / GIF / BMP；视频可导入 MP4 / WebM / MOV / MKV / AVI，循环播放、不出声，要装有 FFmpeg（视频背景不打光影）")
        };
        ui.text(&PLAIN, &HINT, note);
    });
}

fn bg_row(w: &World, page: BgPage, ui: &mut Ui<World>, kit: &Kit) {
    let p = &w.settings;
    let i = page as usize;
    let backdrop = &w.backgrounds[i];
    let importing = p.bg_ui.importing[i];
    ui.node(&ROW, 0, |ui| {
        ui.node(&THUMB[kit.lines()][usize::from(look().hollow)], 0, |ui| {
            if backdrop.blank() {
                if icon_shown(Icon::Image) {
                    ui.icon(&THUMB_ICON, Icon::Image as u32, MUTED);
                } else {
                    ui.text(&PLAIN, &THUMB_TEXT, tr("无图"));
                }
            }
            // 空着也要画：图是每一帧的一步里要了才读入的（见 settings_panel.rs 的 step），退场的图滑走了也由它重写成空的样子
            let frame = p.previews.bg[i].clone();
            ui.draw(&THUMB_IMAGE, 1, move |d, win| {
                let Some(frame) = frame.clone() else { return };
                if !matches!(&frame, BgFrame::Still(_, fade) if *fade >= 1.0) {
                    win.request_frame();
                }
                paint_frame(win, frame, d.bounds, 7.0, 1.0, false);
            });
        });
        ui.node(&BESIDE, 1, |ui| {
            ui.text(&PLAIN, &ITEM, page.label());
            ui.node(&SIDE, 0, |ui| {
                let label = if importing { tr("导入中…") } else if crate::MOBILE { tr("导入图片") } else { tr("导入图片或视频") };
                kit.pill(ui, label, if importing { Act::Busy } else { Act::Idle }, move |w, fx| {
                    SettingsPanel::pick_background(w, page, fx)
                });
                if !w.store.settings.backgrounds.path(page).is_empty() {
                    kit.pill(ui, tr("移除"), Act::Idle, move |w, fx| SettingsPanel::clear_page_background(w, page, fx));
                }
            });
        });
    });
    let error = p.bg_ui.error[i].clone().or_else(|| match backdrop.source() {
        Source::Failed(e) => Some(trf("读取失败：{}", &[&e]).into()),
        _ => backdrop.video_error().map(Into::into),
    });
    if let Some(e) = error {
        ui.text(&PLAIN, &WARN, &e);
    }
}

static ROW_BOX: Skin = col().gap(6.0);
static BESIDE: Skin = col().grow().min_w(0.0).gap(6.0);
static THUMB: [[Skin; 2]; 2] = {
    const T: Skin = row().size(72.0, 44.0).fixed().round(8.0).hidden().center().middle();
    [[T.fill(CHIP), T], [T.fill(CHIP).border(1.0, LINE), T.border(1.0, LINE)]]
};
static THUMB_IMAGE: Skin = cover();
static THUMB_ICON: Skin = block().size(16.0, 16.0).fixed();
static THUMB_TEXT: Type = silky_flat::ty(12.0, MUTED).line(16.0).single();
