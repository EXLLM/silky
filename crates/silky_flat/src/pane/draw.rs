//! 绘制图元：底板、阴影、模糊、字形、表情、图片、路径、平表与自定义绘制；像素取整的小函数。

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use crate::flat::{FlatClip, FlatLayer, GlyphTile};
use crate::geometry::*;
use crate::renderer::CustomDraw;
use crate::scene::{
    AuxTexture, BlurSource, BlurSprite, CustomItem, FlatUse, Instance, PathItem, kind,
};
use crate::typeset::{ALL_PHASES, GlyphKey, SUBPIXEL_STEPS};
use crate::*;

use super::*;

impl Pane {
    pub(super) fn device_clip(&self) -> [f32; 4] {
        let b = self.local_mask();
        let s = self.scale;
        let (key, clip) = self.clip_memo.get();
        if key == (b, s) {
            return clip;
        }
        let near = |v: f32| {
            let r = v.round();
            if (v - r).abs() < 1e-3 { r } else { v }
        };
        let clip = [
            near(b.left().0 * s),
            near(b.top().0 * s),
            near(b.right().0 * s),
            near(b.bottom().0 * s),
        ];
        self.clip_memo.set(((b, s), clip));
        clip
    }

    pub(super) fn visible(clip: &[f32; 4], x0: f32, y0: f32, x1: f32, y1: f32) -> bool {
        x1 > clip[0]
            && x0 < clip[2]
            && y1 > clip[1]
            && y0 < clip[3]
            && clip[2] > clip[0]
            && clip[3] > clip[1]
    }

    pub(super) fn rgba(&self, c: Hsl) -> [f32; 4] {
        let (key, memo) = self.rgba_memo.get();
        if key == (c, self.at.opacity) {
            return memo;
        }
        let rgb: Srgba = c.into();
        let out = [rgb.r, rgb.g, rgb.b, rgb.a * self.at.opacity];
        self.rgba_memo.set(((c, self.at.opacity), out));
        out
    }

    pub fn draw_slab(&mut self, q: Slab) {
        let s = self.scale;
        let b = q.rect.scale(s);
        let clip = self.device_clip();
        let (x0, y0, w, h) = (b.x, b.y, b.width, b.height);
        if w <= 0.0 || h <= 0.0 || !Self::visible(&self.device_cull(), x0, y0, x0 + w, y0 + h) {
            return;
        }
        let r = q.radii.clamped_to(q.rect.size());
        let radii = [
            r.top_left.0 * s,
            r.top_right.0 * s,
            r.bottom_right.0 * s,
            r.bottom_left.0 * s,
        ];
        let bw = q.rim;
        let border = [bw.top.0 * s, bw.right.0 * s, bw.bottom.0 * s, bw.left.0 * s];
        let (color, color2, params) = match q.fill {
            Fill::Solid(c) => (
                self.rgba(c),
                self.rgba(q.rim_color),
                [kind::QUAD, 0.0, 0.0, 0.0],
            ),
            Fill::Linear {
                angle,
                stops: [(c0, t0), (c1, t1)],
            } => (
                self.rgba(c0),
                self.rgba(c1),
                [kind::GRADIENT, angle, t0, t1],
            ),
        };
        if params[0] == kind::GRADIENT && border.iter().any(|v| *v > 0.0) {
            // 渐变与描边分开画：描边当作一个透明底的矩形
            self.scene().push(
                Instance {
                    bounds: [x0, y0, w, h],
                    clip,
                    color,
                    color2,
                    radii,
                    border: [0.0; 4],
                    uv: [0.0; 4],
                    params,
                    edge: [0.0; 4],
                    node: 0,
                },
                AuxTexture::None,
            );
            let bc = self.rgba(q.rim_color);
            self.scene().push(
                Instance {
                    bounds: [x0, y0, w, h],
                    clip,
                    color: [0.0; 4],
                    color2: bc,
                    radii,
                    border,
                    uv: [0.0; 4],
                    params: [kind::QUAD, 0.0, 0.0, 0.0],
                    edge: [0.0; 4],
                    node: 0,
                },
                AuxTexture::None,
            );
            return;
        }
        if color[3] <= 0.0
            && (color2[3] <= 0.0 || border.iter().all(|v| *v <= 0.0))
            && params[0] == kind::QUAD
        {
            return;
        }
        self.scene().push(
            Instance {
                bounds: [x0, y0, w, h],
                clip,
                color,
                color2,
                radii,
                border,
                uv: [0.0; 4],
                params,
                edge: [0.0; 4],
                node: 0,
            },
            AuxTexture::None,
        );
    }

    pub fn draw_shades(&mut self, bounds: Rect<Px>, corner_radii: Radii<Px>, shadows: &[Shade]) {
        self.push_shadows(bounds, corner_radii, shadows, false);
    }

    /// 只画元素外面的部分（内部挖空）：透明的元素不会把阴影整片透出来。shadows 的 offset 要为 0
    pub fn draw_shades_outside(
        &mut self,
        bounds: Rect<Px>,
        corner_radii: Radii<Px>,
        shadows: &[Shade],
    ) {
        self.push_shadows(bounds, corner_radii, shadows, true);
    }

    /// 高斯模糊（σ）的圆角矩形，只留落在另一个圆角矩形 within（圆角 within_radius）里面的部分：
    /// 模糊的边在 within 里面是软的，碰到 within 的边就照它的形状干净地切掉（圆角处也不漏出去）
    pub fn draw_blur_within(
        &mut self,
        bounds: Rect<Px>,
        corner_radii: Radii<Px>,
        sigma: Px,
        color: Hsl,
        within: Rect<Px>,
        within_radius: Px,
    ) {
        if color.a <= 0.0 {
            return;
        }
        let s = self.scale;
        let clip = self.device_clip();
        let sigma = sigma.0.max(0.0) * s;
        let (d, w) = (bounds.scale(s), within.scale(s));
        let m = 3.0 * sigma;
        let (x0, y0, x1, y1) = (
            (d.x - m).max(w.x),
            (d.y - m).max(w.y),
            (d.x + d.width + m).min(w.x + w.width),
            (d.y + d.height + m).min(w.y + w.height),
        );
        if d.width <= 0.0
            || d.height <= 0.0
            || x1 <= x0
            || y1 <= y0
            || !Self::visible(&self.device_cull(), x0, y0, x1, y1)
        {
            return;
        }
        let r = corner_radii;
        let color = self.rgba(color);
        self.scene().push(
            Instance {
                bounds: [d.x, d.y, d.width, d.height],
                clip,
                color,
                color2: [0.0; 4],
                radii: [
                    r.top_left.0 * s,
                    r.top_right.0 * s,
                    r.bottom_right.0 * s,
                    r.bottom_left.0 * s,
                ],
                border: [0.0, within_radius.0.max(0.0) * s, 0.0, 0.0],
                // 留下的范围：within（设备像素的 x, y, w, h）
                uv: [w.x, w.y, w.width, w.height],
                params: [kind::SHADOW, sigma, 0.0, 1.0],
                edge: [0.0; 4],
                node: 0,
            },
            AuxTexture::None,
        );
    }

    pub(super) fn push_shadows(
        &mut self,
        bounds: Rect<Px>,
        corner_radii: Radii<Px>,
        shadows: &[Shade],
        outer: bool,
    ) {
        let s = self.scale;
        let clip = self.device_clip();
        for sh in shadows {
            if sh.color.a <= 0.0 {
                continue;
            }
            let b = bounds.offset(Point::new(sh.dx, sh.dy)).grow(sh.spread);
            let r = corner_radii.map(|r| (*r + sh.spread).max(Px(0.0)));
            let sigma = sh.blur.0.max(0.0) * s;
            let d = b.scale(s);
            let (x0, y0, w, h) = (d.x, d.y, d.width, d.height);
            let m = 3.0 * sigma;
            if w <= 0.0
                || h <= 0.0
                || !Self::visible(&self.device_cull(), x0 - m, y0 - m, x0 + w + m, y0 + h + m)
            {
                continue;
            }
            let color = self.rgba(sh.color);
            self.scene().push(
                Instance {
                    bounds: [x0, y0, w, h],
                    clip,
                    color,
                    color2: [0.0; 4],
                    radii: [
                        r.top_left.0 * s,
                        r.top_right.0 * s,
                        r.bottom_right.0 * s,
                        r.bottom_left.0 * s,
                    ],
                    // 外扩的距离、挪开的距离：挖空时据此还原元素本身的范围
                    border: [sh.spread.0 * s, 0.0, sh.dx.0 * s, sh.dy.0 * s],
                    uv: [0.0; 4],
                    params: [kind::SHADOW, sigma, if outer { 1.0 } else { 0.0 }, 0.0],
                    edge: [0.0; 4],
                    node: 0,
                },
                AuxTexture::None,
            );
        }
    }

    /// 页面缩放途中按梯子（或精确档）取字形（见 GlyphZoom，与 text.rs 的 GlyphRun::run 同一种取法）：
    /// (块的键, 原点（设备像素，位图左上角在它加 left、减 top 个纹素处）, 档与此刻之比)。不在缩放、或正好停在终点时为 None
    fn ladder_glyph(&self, origin: Point<Px>, glyph: &Glyph) -> Option<(GlyphKey, f32, f32, f32)> {
        let (rung, home) = self.glyph_zoom.rung(self.scale);
        let r = self.scale / rung;
        if self.glyph_zoom == crate::text::GlyphZoom::Exact || home && r == 1.0 {
            return None;
        }
        let size_bits = (glyph.size.0 * rung).to_bits();
        let (x, y) = (origin.x.0, origin.y.0);
        let fine = matches!(self.glyph_zoom, crate::text::GlyphZoom::Fine { .. });
        Some(if fine && glyph.ink.is_some() {
            // 精确档：按此刻不取整的位置栅格化，原点是整像素，r 为 1：着色器原样取
            let (p, ix, iy) = crate::typeset::fine_glyph(glyph.font, glyph.id, size_bits, x * self.scale, y * self.scale);
            (p, ix, iy, r)
        } else if home {
            // 终点那一档：照静止时（比例 rung）取整、取位图，整个缩放 r
            let variants = if glyph.ink.is_none() { 1.0 } else { f32::from(SUBPIXEL_STEPS) };
            let qx = fast_floor(x * rung * variants + 0.5) / variants;
            let floor = fast_floor(qx);
            let sub_x = (((qx - floor) * variants) as u8).min(SUBPIXEL_STEPS - 1);
            (GlyphKey { font: glyph.font, glyph: glyph.id, size_bits, sub_x, sub_y: 0 }, floor * r, round_row(y * rung) * r, r)
        } else {
            (GlyphKey { font: glyph.font, glyph: glyph.id, size_bits, sub_x: 0, sub_y: 0 }, x * self.scale, y * self.scale, r)
        })
    }

    /// 按梯子取的字形缩放着画（着色器按矩形与块的大小之比重新取样，见 shaders.wgsl 的 sample_moving）
    fn draw_scaled_glyph(&mut self, (p, ox, oy, r): (GlyphKey, f32, f32, f32), glyph: &Glyph) {
        let fs = glyph.size.0 * self.scale;
        if !Self::visible(&self.device_cull(), ox - fs, oy - fs * 1.5, ox + fs * 2.0, oy + fs) {
            return;
        }
        let Some(t) = self.atlas.glyph(&p, &self.typeset) else {
            return;
        };
        let clip = self.device_clip();
        let color = self.glyph_rgba(glyph, t.color);
        let k = if t.color { kind::COLOR } else { kind::MONO };
        self.scene().push_glyph(
            Instance {
                bounds: [ox + t.left as f32 * r, oy - t.top as f32 * r, t.w as f32 * r, t.h as f32 * r],
                clip,
                color,
                color2: [0.0; 4],
                radii: [0.0; 4],
                border: [0.0; 4],
                uv: [t.x as f32, t.y as f32, (t.x + t.w) as f32, (t.y + t.h) as f32],
                params: [k, 0.0, 0.0, 1.0],
                edge: [0.0; 4],
                node: 0,
            },
            AuxTexture::None,
        );
    }

    /// 按静止位置取块，平移的零头留给着色器或模糊精灵，避免运动中反复换亚像素档。
    pub(super) fn glyph_params(&self, origin: Point<Px>, glyph: &Glyph) -> (GlyphKey, f32, f32) {
        let (font_id, glyph_id, font_size, emoji) =
            (glyph.font, glyph.id, glyph.size, glyph.ink.is_none());
        let s = self.scale;
        let (ox, oy) = (origin.x.0 * s, origin.y.0 * s);
        let variants = if emoji {
            1.0
        } else {
            f32::from(SUBPIXEL_STEPS)
        };
        let (ix, iy, variant) = glyph_position(ox, oy, self.at.motion_x * s, self.at.glyph_shift, variants);
        let p = GlyphKey {
            font: font_id,
            glyph: glyph_id,
            size_bits: (font_size.0 * s).to_bits(),
            sub_x: variant.min(SUBPIXEL_STEPS - 1),
            sub_y: 0,
        };
        (p, ix, iy)
    }

    pub fn draw_glyph(&mut self, origin: Point<Px>, glyph: Glyph) {
        let Some(color) = glyph.ink else {
            return self.draw_color_glyph(origin, glyph);
        };
        let color = self.inked(color, origin.x);
        let glyph = Glyph {
            ink: Some(color),
            ..glyph
        };
        if let Some(s) = self.at.text_blur {
            return self.draw_glyph_blurred(
                origin,
                glyph,
                SpriteBlur {
                    sigma: Point::new(Px(s), Px(s)),
                    gain: 1.0,
                    fade: None,
                },
            );
        }
        if let Some(l) = self.ladder_glyph(origin, &glyph) {
            return self.draw_scaled_glyph(l, &glyph);
        }
        let (mut p, ix, mut iy) = self.glyph_params(origin, &glyph);
        // 四个相位合在一张里的块：此刻的相位记在实例上，所在的层再挪多少由着色器接着算
        let mut phase = f32::from(p.sub_y);
        if self.at.text_phases {
            p.sub_y = ALL_PHASES;
            let shift = self.at.glyph_shift;
            if shift != 0.0 {
                // 位移不取整到 1/4 像素：相位带小数，同着色器里按层的平移挪（shaders.wgsl 的 vs_main、snap_phase）
                let n = f32::from(ALL_PHASES);
                let y = iy;
                let q = (y - fast_floor(y)) * n;
                let q = if (q - q.round()).abs() < 1e-3 {
                    q.round()
                } else {
                    q
                };
                (iy, phase) = if q >= n {
                    (fast_floor(y) + 1.0, 0.0)
                } else {
                    (fast_floor(y), q)
                };
            }
        }
        // 粗略剔除：字号范围以外的不必栅格化
        let fs = glyph.size.0 * self.scale;
        if !Self::visible(
            &self.device_cull(),
            ix - fs,
            iy - fs * 1.5,
            ix + fs * 2.0,
            iy + fs,
        ) {
            return;
        }
        let clip = self.device_clip();
        let Some(t) = self.atlas.glyph(&p, &self.typeset) else {
            return;
        };
        let phased = p.sub_y == ALL_PHASES && !t.color;
        let h = if phased {
            crate::typeset::phased_height(t.h)
        } else {
            t.h
        };
        let (x0, y0) = (ix + t.left as f32, iy - t.top as f32);
        if !Self::visible(&self.device_cull(), x0, y0, x0 + t.w as f32, y0 + h as f32) {
            return;
        }
        let (k, color) = if t.color {
            (kind::COLOR, [1.0, 1.0, 1.0, color.a * self.at.opacity])
        } else {
            (kind::MONO, self.rgba(color))
        };
        self.scene().push_glyph(
            Instance {
                bounds: [x0, y0, t.w as f32, h as f32],
                clip,
                color,
                color2: [0.0; 4],
                radii: [0.0; 4],
                border: [0.0; 4],
                uv: [
                    t.x as f32,
                    t.y as f32,
                    (t.x + t.w) as f32,
                    (t.y + t.h) as f32,
                ],
                params: [
                    k,
                    if phased { 1.0 } else { 0.0 },
                    if phased { phase } else { 0.0 },
                    0.0,
                ],
                edge: [0.0; 4],
                node: 0,
            },
            AuxTexture::None,
        );
    }

    /// 彩色字形（emoji）：不吃颜色，只随元素不透明度淡入淡出
    fn draw_color_glyph(&mut self, origin: Point<Px>, glyph: Glyph) {
        if let Some(s) = self.at.text_blur {
            return self.draw_glyph_blurred(
                origin,
                glyph,
                SpriteBlur {
                    sigma: Point::new(Px(s), Px(s)),
                    gain: 1.0,
                    fade: None,
                },
            );
        }
        if let Some(l) = self.ladder_glyph(origin, &glyph) {
            return self.draw_scaled_glyph(l, &glyph);
        }
        let (p, ix, iy) = self.glyph_params(origin, &glyph);
        let fs = glyph.size.0 * self.scale;
        if !Self::visible(
            &self.device_cull(),
            ix - fs,
            iy - fs * 1.5,
            ix + fs * 2.0,
            iy + fs,
        ) {
            return;
        }
        let clip = self.device_clip();
        let Some(t) = self.atlas.glyph(&p, &self.typeset) else {
            return;
        };
        let (x0, y0) = (ix + t.left as f32, iy - t.top as f32);
        if !Self::visible(
            &self.device_cull(),
            x0,
            y0,
            x0 + t.w as f32,
            y0 + t.h as f32,
        ) {
            return;
        }
        let (k, color) = if t.color {
            (kind::COLOR, [1.0, 1.0, 1.0, self.at.opacity])
        } else {
            (kind::MONO, [0.0, 0.0, 0.0, self.at.opacity])
        };
        self.scene().push_glyph(
            Instance {
                bounds: [x0, y0, t.w as f32, t.h as f32],
                clip,
                color,
                color2: [0.0; 4],
                radii: [0.0; 4],
                border: [0.0; 4],
                uv: [
                    t.x as f32,
                    t.y as f32,
                    (t.x + t.w) as f32,
                    (t.y + t.h) as f32,
                ],
                params: [k, 0.0, 0.0, 0.0],
                edge: [0.0; 4],
                node: 0,
            },
            AuxTexture::None,
        );
    }

    pub(super) fn push_blur(
        &mut self,
        sprite: Rect<f32>,
        color: [f32; 4],
        blur: SpriteBlur,
        source: BlurSource,
    ) {
        let s = self.scale;
        let sigma = [blur.sigma.x.0.max(0.0) * s, blur.sigma.y.0.max(0.0) * s];
        // 多留一个像素：精灵可以落在亚像素位置上（双线性采样再往外摊开不到一个像素）
        let (mx, my) = (
            fast_ceil(sigma[0] * 3.0) + 1.0,
            fast_ceil(sigma[1] * 3.0) + 1.0,
        );
        let bounds = Rect::new(
            Point::new(sprite.x - mx, sprite.y - my),
            Size::new(sprite.width + 2.0 * mx, sprite.height + 2.0 * my),
        );
        let clip = self.device_clip();
        if !Self::visible(
            &self.device_cull(),
            bounds.left(),
            bounds.top(),
            bounds.right(),
            bounds.bottom(),
        ) {
            return;
        }
        let fade = blur.fade.map_or([0.0, 0.0], |(a, b)| [a.0 * s, b.0 * s]);
        self.scene().push_blurred(BlurSprite {
            sprite_bounds: sprite,
            bounds,
            clip,
            color,
            sigma,
            gain: blur.gain,
            fade,
            edge: [0.0; 4],
            node: 0,
            source,
        });
    }

    fn draw_glyph_blurred(&mut self, origin: Point<Px>, glyph: Glyph, blur: SpriteBlur) {
        // 缩放途中按梯子取（见 ladder_glyph），精灵按档与此刻之比缩放
        let (p, ix, iy, r) = self.ladder_glyph(origin, &glyph).unwrap_or_else(|| {
            let (p, ix, iy) = self.glyph_params(origin, &glyph);
            (p, ix, iy, 1.0)
        });
        let Some(t) = self.atlas.glyph(&p, &self.typeset) else {
            return;
        };
        let sprite = Rect::new(
            Point::new(ix + t.left as f32 * r, iy - t.top as f32 * r),
            Size::new(t.w as f32 * r, t.h as f32 * r),
        );
        let c = self.glyph_rgba(&glyph, t.color);
        self.push_blur(
            sprite,
            c,
            blur,
            BlurSource::Atlas {
                color: t.color,
                tile: [t.x, t.y, t.w, t.h],
            },
        );
    }

    /// 精灵的颜色：彩色块只乘不透明度；没有颜色的单色块（找不到彩色版的 emoji）画成黑的
    fn glyph_rgba(&self, glyph: &Glyph, color_tile: bool) -> [f32; 4] {
        match glyph.ink {
            Some(c) if color_tile => [1.0, 1.0, 1.0, c.a * self.at.opacity],
            Some(c) => self.rgba(c),
            None if color_tile => [1.0, 1.0, 1.0, self.at.opacity],
            None => [0.0, 0.0, 0.0, self.at.opacity],
        }
    }

    /// 运动中的字形（入场动画）：按静止时的原点 rest 取字形块（与 draw_glyph 在 rest 画出的是同一块：同字号、同亚像素档），
    /// 再以字形原点为中心缩放 scale、平移 offset（逻辑像素），作为模糊精灵画出来。位置不取整、大小不分档：
    /// - 逐帧换字号就要逐帧重新栅格化，位图的整数偏移随字号跳变，字在动画途中上下左右抽动一个像素，
    ///   一段长回复下来字形贴图集还会被几十种字号塞满、整页清空重来（那一帧卡一下）；
    /// - 竖直方向取整的话，缓动收尾时每帧不到一个像素的位移攒成一格一格的跳动。
    ///
    /// offset 为 0、scale 为 1 时与 draw_glyph(rest) 逐像素一致，落定换成清晰字形时不跳
    ///
    /// 起始大小大于 1 时这是把位图放大，比按轮廓重画软一点。专门看过入场放大改走 GPU 矢量轮廓
    /// （着色器里按轮廓逐帧画运动中的字）值不值，结论是不值，理由：
    /// - 碰到的情形少。默认起始大小 0.7，是缩小，双线性取样没问题；放大只在用户把“起始大小”滑块拉过 1 时有（最大 2），
    ///   加载、打字、表格等几处入场都是 1；
    /// - 多出来的模糊小。位图的每个纹素是一个像素方格的平均（方差 1/12），双线性取样再叠一个纹素宽的三角核（方差 1/6），
    ///   放大 scale 倍后合起来方差 ¼·scale² 设备像素²。scale 为 1 时精灵落在亚像素位置上也有这些，
    ///   放大多出来的只是 σ ≈ ½√(scale² − 1)：scale = 2 时 0.74、1.3 时 0.36 设备像素；
    /// - 开着入场模糊就盖住了。按默认的缓动与模糊（10.5px，见 rise::paint::motion_at）逐点算，起始大小 2 时它在合起来的 σ 里
    ///   不到 3%；等入场模糊退到 1 像素上下，scale 已不到 1.04、只多 0.15 像素以内。3 倍屏上入场模糊按逻辑像素算、跟着变大，占比更小；
    /// - 只有模糊度拉到 0、起始大小又大于 1 时看得出：头四分之一的时长里（默认 0.2 秒）多 0.3–0.74 设备像素，
    ///   这时字还在淡入（前一成时长不透明度不到 0.76），高倍率屏上折成逻辑像素再小几倍；
    /// - 改了反而丢东西。为这一种设置组合，每帧要按轮廓画所有在入场的字（代价见 atlas.rs 开头），
    ///   还会丢掉上面“scale 为 1 时与 draw_glyph(rest) 逐像素一致”这一条，落定换回贴图集里的字时可能跳一下
    pub fn draw_glyph_moving(
        &mut self,
        rest: Point<Px>,
        offset: Point<Px>,
        scale: f32,
        glyph: Glyph,
        blur: SpriteBlur,
    ) {
        let Some((t, sprite)) = self.moving_sprite(rest, offset, scale, &glyph) else {
            return;
        };
        let c = self.glyph_rgba(&glyph, t.color);
        let blur = self.text_blurred(blur);
        self.push_blur(
            sprite,
            c,
            blur,
            BlurSource::Atlas {
                color: t.color,
                tile: [t.x, t.y, t.w, t.h],
            },
        );
    }

    /// 运动中字形的块与精灵矩形（设备像素）
    #[allow(clippy::too_many_arguments)]
    pub(super) fn moving_sprite(
        &mut self,
        rest: Point<Px>,
        offset: Point<Px>,
        scale: f32,
        glyph: &Glyph,
    ) -> Option<(crate::atlas::Tile, Rect<f32>)> {
        // 页面缩放途中：块按梯子取（见 ladder_glyph），原点不取整，缩放再乘上档与此刻之比
        if let Some((p, ox, oy, r)) = self.ladder_glyph(rest, glyph) {
            let t = self.atlas.glyph(&p, &self.typeset)?;
            let s = self.scale;
            let k = scale.max(0.0) * r;
            let (ox, oy) = (ox + offset.x.0 * s, oy + offset.y.0 * s);
            return Some((t, Rect::new(Point::new(ox + t.left as f32 * k, oy - t.top as f32 * k), Size::new(t.w as f32 * k, t.h as f32 * k))));
        }
        let (p, ix, iy) = self.glyph_params(rest, glyph);
        let t = self.atlas.glyph(&p, &self.typeset)?;
        let s = self.scale;
        let variants = if glyph.ink.is_none() {
            1.0
        } else {
            f32::from(SUBPIXEL_STEPS)
        };
        // 块里字形原点的位置：静止时落在 (qx, iy)，位图左上角在 (ix + left, iy - top)
        let qx = ix + f32::from(p.sub_x) / variants;
        let (ox, oy) = (qx + offset.x.0 * s, iy + offset.y.0 * s);
        let k = scale.max(0.0);
        let origin = Point::new(ox + (ix + t.left as f32 - qx) * k, oy - t.top as f32 * k);
        Some((
            t,
            Rect::new(origin, Size::new(t.w as f32 * k, t.h as f32 * k)),
        ))
    }

    /// 把图里 uv（归一化的左、上、右、下）这一块画进 bounds。shade 乘在图的颜色上：1 为原样，越小越暗
    pub fn draw_image(
        &mut self,
        bounds: Rect<Px>,
        corner_radii: Radii<Px>,
        image: Arc<Bitmap>,
        uv: [f32; 4],
        shade: f32,
    ) {
        let s = self.scale;
        let b = bounds.scale(s);
        let clip = self.device_clip();
        let (x0, y0, w, h) = (b.x, b.y, b.width, b.height);
        if w <= 0.0 || h <= 0.0 || !Self::visible(&self.device_cull(), x0, y0, x0 + w, y0 + h) {
            return;
        }
        let r = corner_radii.clamped_to(bounds.size());
        let id = image.id;
        // params.z 是几个标记：1 不透明（见 Scene::occluder），2 预乘、带 mipmap（见 Bitmap::mipmapped）
        let flags = u8::from(image.is_opaque()) | u8::from(image.is_mipmapped()) << 1;
        let opacity = self.at.opacity;
        self.scene().images.push(image);
        self.scene().push(
            Instance {
                bounds: [x0, y0, w, h],
                clip,
                color: [shade, shade, shade, opacity],
                color2: [0.0; 4],
                radii: [
                    r.top_left.0 * s,
                    r.top_right.0 * s,
                    r.bottom_right.0 * s,
                    r.bottom_left.0 * s,
                ],
                border: [0.0; 4],
                uv,
                params: [kind::IMAGE, 0.0, f32::from(flags), 0.0],
                edge: [0.0; 4],
                node: 0,
            },
            AuxTexture::Image(id),
        );
    }

    pub fn draw_image_blurred(&mut self, bounds: Rect<Px>, image: Arc<Bitmap>, blur: SpriteBlur) {
        let b = bounds.scale(self.scale);
        let sprite = Rect::new(Point::new(b.x, b.y), Size::new(b.width, b.height));
        let c = [1.0, 1.0, 1.0, self.at.opacity];
        self.push_blur(sprite, c, blur, BlurSource::Image(image));
    }

    /// 在当前设备倍率下编译并提交路径。保留返回值即可对同一帧做局部命中。
    pub fn draw_geometry(&mut self, geometry: &mut PathGeometry, space: &PathSpace, color: impl Into<Hsl>) -> anyhow::Result<PlacedPath> {
        let placed = geometry.prepare(space, f64::from(self.scale))?;
        self.draw_path_at(placed.path(), placed.offset(), color);
        Ok(placed)
    }

    pub fn draw_path(&mut self, path: Path, color: impl Into<Hsl>) {
        self.draw_path_at(&path, Point::new(Px(0.0), Px(0.0)), color);
    }

    /// 同一条路径平移到 offset 处画（构造好的路径可以缓存着反复用，见 icons.rs）
    pub fn draw_path_at(&mut self, path: &Path, offset: Point<Px>, color: impl Into<Hsl>) {
        let s = self.scale;
        let clip = self.device_clip();
        let b = path.bounds.offset(offset).scale(s);
        let (x0, y0) = (b.x.floor() - 1.0, b.y.floor() - 1.0);
        let (x1, y1) = ((b.x + b.width).ceil() + 1.0, (b.y + b.height).ceil() + 1.0);
        if path.edges.is_empty() || !Self::visible(&self.device_cull(), x0, y0, x1, y1) {
            return;
        }
        let color = self.rgba(self.inked(color.into(), path.bounds.x + offset.x));
        let instance = self.scene().push(
            Instance {
                bounds: [x0, y0, x1 - x0, y1 - y0],
                clip,
                color,
                color2: [0.0; 4],
                radii: [0.0; 4],
                border: [0.0; 4],
                uv: [0.0; 4],
                params: [kind::PATH, 0.0, 0.0, 0.0],
                edge: [0.0; 4],
                node: 0,
            },
            AuxTexture::PathAtlas,
        );
        self.scene().paths.push(PathItem {
            hash: path.hash,
            edges: path.edges.clone(),
            origin: [offset.x.0, offset.y.0],
            scale: s,
            bounds: [x0 as i32, y0 as i32, (x1 - x0) as i32, (y1 - y0) as i32],
            instance,
        });
    }

    /// 平表界面的一段图元（见 flat.rs），排在已经画的东西上面。一层常分成几段画（中间夹着自定义绘制、模糊的字）。
    /// 表头与最外面的裁切区按此刻的样子填好
    pub fn draw_flat(
        &mut self,
        layer: &Rc<std::cell::RefCell<FlatLayer>>,
        range: Range<u32>,
        aux: FlatAux,
    ) {
        let clip = FlatClip {
            rect: self.device_clip(),
            edge: self.at.edge,
        };
        let (outer, opacity) = (self.at.motion, self.at.opacity);
        layer.borrow_mut().set_head(outer, opacity, clip);
        if range.is_empty() {
            return;
        }
        let aux = match aux {
            FlatAux::None => AuxTexture::None,
            FlatAux::Paths => AuxTexture::PathAtlas,
        };
        self.scene().push_flat(FlatUse {
            layer: layer.clone(),
            aux,
            range,
        });
    }

    /// 一段字要用的字形一起报给贴图集（见 Atlas::prefetch）
    pub fn glyph_prefetch(&mut self, keys: &[GlyphKey]) {
        self.atlas.prefetch(keys, &self.typeset);
    }

    /// 字形在贴图集里的那一块（没有的当场栅格化）；没有墨迹时为 None
    pub fn glyph_tile(&mut self, p: &GlyphKey) -> Option<GlyphTile> {
        let t = self.atlas.glyph(p, &self.typeset)?;
        Some(GlyphTile {
            x: t.x,
            y: t.y,
            w: t.w,
            h: t.h,
            color: t.color,
            left: t.left,
            top: t.top,
        })
    }

    /// 字形贴图集清空过几次：清空之后先前拿到的块都作废
    pub fn glyph_generation(&self) -> u64 {
        self.atlas.generation
    }

    /// 此刻画的字要不要取四个竖直相位合在一张里的块（在滚动的内容里，见 with_text_phases）
    pub fn text_phases(&self) -> bool {
        self.at.text_phases
    }

    /// 一段自定义的 wgpu 绘制（见 renderer::custom）
    pub fn draw_custom(&mut self, bounds: Rect<Px>, draw: Arc<dyn CustomDraw>) {
        let s = self.scale;
        let b = bounds.scale(s);
        let m = self.local_mask().scale(s);
        if !Self::visible(&self.device_cull(), b.x, b.y, b.x + b.width, b.y + b.height) {
            return;
        }
        let (born, opacity) = (self.frame_time, self.at.opacity);
        self.scene().push_custom(CustomItem {
            draw,
            bounds: Rect::new(Point::new(b.x, b.y), Size::new(b.width, b.height)),
            clip: Rect::new(Point::new(m.x, m.y), Size::new(m.width, m.height)),
            opacity,
            node: 0,
            born,
        });
    }
}

/// 基线 x86-64 没有 roundss，f32::floor / ceil 都是函数调用，而每个字形每帧要取整两三次。
/// 2^23 以上（以及 NaN、无穷）的值本来就没有小数部分，原样返回
#[inline]
pub(crate) fn fast_floor(v: f32) -> f32 {
    if !(v.abs() < 8_388_608.0) {
        return v;
    }
    let t = v as i32 as f32;
    if t > v { t - 1.0 } else { t }
}

#[inline]
pub(crate) fn fast_ceil(v: f32) -> f32 {
    if !(v.abs() < 8_388_608.0) {
        return v;
    }
    let t = v as i32 as f32;
    if t < v { t + 1.0 } else { t }
}

/// 在设备像素坐标中分离静止字形的水平相位和连续位移。
#[inline]
fn glyph_position(x: f32, y: f32, dx: f32, dy: f32, variants: f32) -> (f32, f32, u8) {
    let qx = fast_floor((x - dx) * variants + 0.5) / variants;
    let ix = fast_floor(qx);
    (ix + dx, round_row(y - dy) + dy, ((qx - ix) * variants) as u8)
}

/// 字形的基线落在哪一行设备像素：正好半个像素的往上一行。整体平移整数个像素时结果跟着平移（同 geometry.rs 的 round_edge）；
/// 平移中的字减回静止位置时带着浮点误差，离半个像素不到 1/64 的都算正好，落定前一帧不会跳 1px
#[inline]
pub(super) fn round_row(v: f32) -> f32 {
    fast_ceil(v - 0.5 - 1.0 / 64.0)
}

#[cfg(test)]
mod edge_tests {
    use crate::sway::merge_edges;

    #[test]
    pub(super) fn nested_soft_edges_keep_the_outer_fade() {
        let list = [100.0, 130.0, 870.0, 900.0];
        assert_eq!(merge_edges([0.0; 4], list), list, "最外层照搬");
        assert_eq!(
            merge_edges(list, [300.0, 300.0, 400.0, 420.0]),
            [100.0, 130.0, 400.0, 420.0],
            "里面只有下边渐隐：上边沿用列表的"
        );
        assert_eq!(merge_edges(list, [0.0; 4]), list, "里面不渐变：沿用外层");
        assert_eq!(
            merge_edges(list, [80.0, 140.0, 860.0, 880.0]),
            [100.0, 140.0, 860.0, 880.0],
            "两层都有：各取更靠里的"
        );
    }
}

#[cfg(test)]
mod rounding_tests {
    use super::*;

    #[test]
    fn glyph_motion_preserves_fractional_offsets() {
        for variants in [1.0, 4.0] {
            let (x, y) = (-2.25, 8.5);
            let (ix, iy, phase) = glyph_position(x, y, 0.0, 0.0, variants);
            for step in -96..=96 {
                let dx = step as f32 / 64.0;
                let dy = -dx * 0.75;
                assert_eq!(glyph_position(x + dx, y + dy, dx, dy, variants), (ix + dx, iy + dy, phase));
            }
        }
    }

    #[test]
    pub(super) fn fast_rounding_matches_std() {
        let mut v = -40_000.0f32;
        while v < 40_000.0 {
            assert_eq!(fast_floor(v), v.floor(), "{v}");
            assert_eq!(fast_ceil(v), v.ceil(), "{v}");
            v += 0.137;
        }
        for v in [
            0.0,
            -0.0,
            0.5,
            -0.5,
            1.0,
            -1.0,
            8_388_607.5,
            -8_388_607.5,
            8_388_608.0,
            1e20,
            -1e20,
            f32::INFINITY,
            f32::NEG_INFINITY,
        ] {
            assert_eq!(fast_floor(v), v.floor(), "{v}");
            assert_eq!(fast_ceil(v), v.ceil(), "{v}");
        }
        assert!(fast_floor(f32::NAN).is_nan() && fast_ceil(f32::NAN).is_nan());
    }

    /// 整体平移整数个像素时取整的结果跟着平移，正好半个像素的、带着浮点误差的也一样：滚动途中行与行之间不抽动
    #[test]
    pub(super) fn rows_round_the_same_wherever_they_scroll() {
        for frac in [0.0, 0.25, 0.44, 0.5, 0.56, 0.75] {
            let (row, edge) = (
                round_row(frac),
                crate::geometry::snap_span(frac, 40.0, 1.0, true).0,
            );
            for base in [-70_000.0f32, -3001.0, -1.0, 0.0, 7.0, 4096.0, 70_000.0] {
                for noise in [-0.004, 0.0, 0.004] {
                    let v = base + frac + noise;
                    assert_eq!(round_row(v) - base, row, "{base} + {frac} + {noise}");
                    assert_eq!(
                        crate::geometry::snap_span(v, 40.0, 1.0, true).0 - base,
                        edge,
                        "{base} + {frac} + {noise}"
                    );
                }
            }
        }
    }
}
