//! 焦点，以及绘制时的作用域状态：裁切、遮罩、透明度、文字模糊、字形与动效偏移。

use crate::pane_surface::PaintPart;
use crate::geometry::*;
use crate::sway::{merge_edges, Motion};
use crate::platform::ImeTarget;
use crate::scene::Scene;
use crate::*;

use super::*;

impl Pane {
    pub fn focus(&mut self, handle: &FocusKey) {
        if self.focus != Some(*handle) {
            self.focus = Some(*handle);
            self.ime_dirty = true;
            self.redraw_all();
        }
    }

    pub fn blur(&mut self) {
        if self.focus.take().is_some() {
            self.ime_dirty = true;
            self.redraw_all();
        }
    }

    pub fn focused(&self) -> Option<FocusKey> {
        self.focus
    }

    pub(super) fn with_root<R>(&mut self, f: impl FnOnce(&mut dyn crate::screen::Drive, &mut Pane) -> R) -> Option<R> {
        let mut root = self.screen.take()?;
        let result = f(&mut *root, self);
        self.screen = Some(root);
        Some(result)
    }

    pub(super) fn notify_focus_changes(&mut self, rt: &mut Rt) {
        self.with_root(|root, pane| root.focus_changed(pane, rt));
    }

    /// 为当前层染色。band 为（中心, 半宽）（逻辑像素，窗口坐标 x）时只染那一条带：每个字按它的左缘往两边平滑地减到 0。
    /// 与动画层的染色（Motion::sweep）同一种算法：显卡上的层满了退回这里时画出来一样
    pub fn with_ink_band<R>(&mut self, ink: Option<Hsl>, k: f32, band: Option<(f32, f32)>, f: impl FnOnce(&mut Pane) -> R) -> R {
        match ink.filter(|_| k > 0.0) {
            Some(c) => {
                self.at.ink.push((c, k.min(1.0), band));
                let r = f(self);
                self.at.ink.pop();
                r
            }
            None => f(self),
        }
    }

    /// 左缘在 x（逻辑像素，窗口坐标）的字或图标按染色栈染过的颜色
    pub(crate) fn inked(&self, color: Hsl, x: Px) -> Hsl {
        if self.at.ink.is_empty() {
            return color;
        }
        let k_at = |&(_, k, band): &InkMix| band.map_or(k, |(c, half)| k * crate::sway::band_weight(x.0, c, half));
        // 完全染色的一层盖住它外面的所有层：从最里面那个完全染色的开始往里叠
        let from = self.at.ink.iter().rposition(|e| k_at(e) >= 1.0).unwrap_or(0);
        let mut c = color;
        for e in &self.at.ink[from..] {
            let k = k_at(e);
            if k <= 0.0 {
                continue;
            }
            let full = Hsl { a: color.a * e.0.a, ..e.0 };
            c = if k >= 1.0 { full } else { crate::fx::mix_color(c, full, k) };
        }
        c
    }

    pub fn clip(&self) -> Rect<Px> {
        self.at.clip.content
    }

    /// 实例要记下的裁切区：不在动的层里时就是 clip；在层里时只算层里加的（层外的由层自己带着，不跟着层动）
    pub(super) fn local_mask(&self) -> Rect<Px> {
        self.at.clip.local
    }

    /// 剔除看不见的东西用的范围：不在动的层里时就是 clip。在层里时外面的裁切区按这一层整段动画能走到的范围放宽：
    /// 静止时在外面、动画途中会挪进来的东西不能先剔掉。只按它跳过绘制；量位置（视口在哪）仍用 clip
    pub fn cull_mask(&self) -> Rect<Px> {
        self.at.clip.cull
    }

    /// cull_mask 换成设备像素
    pub(super) fn device_cull(&self) -> [f32; 4] {
        if self.at.motion == 0 {
            return self.device_clip();
        }
        let (b, s) = (self.cull_mask(), self.scale);
        [b.left().0 * s, b.top().0 * s, b.right().0 * s, b.bottom().0 * s]
    }

    /// 在 m 里画（与外面的裁切区相交）
    pub fn with_clip<R>(&mut self, m: Rect<Px>, f: impl FnOnce(&mut Pane) -> R) -> R {
        let outer = self.at.clip;
        self.at.clip = DrawClip { content: m.intersect(&outer.content), local: m.intersect(&outer.local), cull: m.intersect(&outer.cull) };
        let r = f(self);
        self.at.clip = outer;
        r
    }

    /// 当前范围的上下边缘改成渐变（窗口坐标）：top 为 (全透明处, 不透明处)，bottom 为 (不透明处, 全透明处)。
    /// 只影响实例与模糊精灵；自定义绘制（玻璃、动态角色）仍按硬裁切。
    /// 嵌套时与外层合并（见 merge_edges）：不合并的话里面一层（如消息列表里正在收起的思考过程）丢掉外层的渐隐，滚到列表边上被一刀切开
    pub fn with_soft_edges<R>(&mut self, top: (Px, Px), bottom: (Px, Px), f: impl FnOnce(&mut Pane) -> R) -> R {
        let s = self.scale;
        let edge = merge_edges(self.at.edge, [top.0.0 * s, top.1.0 * s, bottom.0.0 * s, bottom.1.0 * s]);
        let old = std::mem::replace(&mut self.at.edge, edge);
        self.scene().edge = edge;
        let r = f(self);
        self.at.edge = old;
        self.scene().edge = old;
        r
    }

    pub fn opacity(&self) -> f32 {
        self.at.opacity
    }

    /// 文字模糊：sigma 为 None 时沿用外层的设置；有值时（逻辑像素）这里面画出的字形都按它高斯模糊，传给内表
    pub fn with_text_blur<R>(&mut self, sigma: Option<f32>, f: impl FnOnce(&mut Pane) -> R) -> R {
        match sigma.filter(|s| *s > 0.0) {
            Some(s) => {
                let outer = self.at.text_blur.replace(s);
                let r = f(self);
                self.at.text_blur = outer;
                r
            }
            None => f(self),
        }
    }

    /// 这里面画出的字形比静止时往下平移了 dy（逻辑像素，元素的偏移由调用方另外加上，与字形同步）：
    /// 静止位置照常对齐到整像素行，位移部分按 1/4 像素绘制。平时字只按整像素行绘制，慢慢平移时一格一格地跳；
    /// 这样平移中的字与框一起连续地走，落定（dy 为 0）后与从没动过的字一模一样，不会在停下的那一刻跳半个像素。嵌套时位移相加
    /// 此刻 with_glyph_shift 里的竖直位移（逻辑像素）：自己对齐到像素的绘制（细线）减掉它再对齐、再加回来，
    /// 跟着内容连续地走，落定后照旧落在整像素上
    pub fn glyph_shift(&self) -> Px {
        Px(self.at.glyph_shift / self.scale)
    }

    pub fn with_glyph_shift<R>(&mut self, dy: Px, f: impl FnOnce(&mut Pane) -> R) -> R {
        if dy.0 == 0.0 || !dy.0.is_finite() {
            return f(self);
        }
        let outer = self.at.glyph_shift;
        self.at.glyph_shift += dy.0 * self.scale;
        let r = f(self);
        self.at.glyph_shift = outer;
        r
    }

    /// 这里面的字会竖直地动（滚动的内容，见 motion.rs 的 Motion::live）：字形一次栅格化好四个竖直的 1/4 像素位置，
    /// 动起来时挪到哪个位置由显卡按所在层的平移去取，不用重画、也不用再栅格化。静止时也取这种块，起步那一帧不必把一屏的字重新栅格化
    pub fn with_text_phases<R>(&mut self, on: bool, f: impl FnOnce(&mut Pane) -> R) -> R {
        self.with_text_phases_exact(self.at.text_phases || on, f)
    }

    pub(crate) fn with_text_phases_exact<R>(&mut self, on: bool, f: impl FnOnce(&mut Pane) -> R) -> R {
        let outer = std::mem::replace(&mut self.at.text_phases, on);
        let r = f(self);
        self.at.text_phases = outer;
        r
    }

    /// 这里面的内容此刻比静止时往右平移了 dx（逻辑像素，平移本身由调用方另外加上，例如换页、抽屉条目的滑入）：
    /// 自己对齐到像素的元素按静止位置对齐、再把平移加回来（见 motion_x），跟着内容连续地走，不按窗口的整像素一格格跳；
    /// 落定（dx 为 0）后照旧落在整像素上。字形水平方向本来就按 1/4 像素画，不受它影响。嵌套时位移相加
    pub fn with_motion_x<R>(&mut self, dx: Px, f: impl FnOnce(&mut Pane) -> R) -> R {
        if dx.0 == 0.0 || !dx.0.is_finite() {
            return f(self);
        }
        let outer = self.at.motion_x;
        self.at.motion_x += dx.0;
        let r = f(self);
        self.at.motion_x = outer;
        r
    }

    /// 此刻 with_motion_x 里的水平位移（逻辑像素）
    pub fn motion_x(&self) -> Px {
        Px(self.at.motion_x)
    }

    /// 把 b 的四条边对齐到设备像素。布局的结果已经对齐了（见 snap_placement），这是给绘制时按字的位置、按比例另算的框用的
    /// （行内代码的底色、object-fit 摆进框里的图）。按静止位置对齐：减掉 with_glyph_shift、with_motion_x 登记的位移，取整，再加回来，
    /// 平移途中跟着内容连续地走，落定后落在整像素上。不到一个设备像素的边只对齐起点、保留粗细
    pub fn snap_rect(&self, b: Rect<Px>) -> Rect<Px> {
        let s = self.scale;
        if !(s > 0.0 && s.is_finite()) {
            return b;
        }
        let (mx, my) = (self.at.motion_x, self.at.glyph_shift / s);
        let (x, w) = crate::geometry::snap_span(b.x.0 - mx, b.width.0, s, false);
        let (y, h) = crate::geometry::snap_span(b.y.0 - my, b.height.0, s, false);
        Rect::new(Point::new(Px(x + mx), Px(y + my)), Size::new(Px(w), Px(h)))
    }

    /// 原点在 y（逻辑像素）的字形，基线实际画在哪（逻辑像素）：静止的字取整到设备像素行，with_glyph_shift 里的按静止位置取整、
    /// 再加上位移（同 glyph_params）。下划线、删除线按它摆，离字的距离每一行都一样，线也落在整像素行上
    pub fn baseline_y(&self, y: Px) -> Px {
        let s = self.scale;
        let oy = y.0 * s;
        let shift = self.at.glyph_shift;
        Px((round_row(oy - shift) + shift) / s)
    }

    /// 文字模糊开着时，运动中的字形的模糊与它合成：两个高斯卷起来，σ 的平方相加
    pub(super) fn text_blurred(&self, blur: SpriteBlur) -> SpriteBlur {
        let Some(s) = self.at.text_blur else { return blur };
        let add = |v: Px| Px((v.0 * v.0 + s * s).sqrt());
        SpriteBlur { sigma: Point::new(add(blur.sigma.x), add(blur.sigma.y)), ..blur }
    }

    /// 里面画的都再乘上不透明度 o
    pub fn with_opacity<R>(&mut self, o: f32, f: impl FnOnce(&mut Pane) -> R) -> R {
        let prev = self.at.opacity;
        self.at.opacity = prev * o.clamp(0.0, 1.0);
        let r = f(self);
        self.at.opacity = prev;
        r
    }

    /// 登记一层动画（摆放时，见 Sway）：层里的内容按静止位置画，显卡按 motion 摆放。
    /// 层满了、或设了 SILKY_CPU_MOTION（对照用）时为 None，调用方退回 CPU 上平移、淡化
    pub(crate) fn push_motion(&mut self, motion: Motion) -> Option<u32> {
        static CPU: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *CPU.get_or_init(|| std::env::var_os("SILKY_CPU_MOTION").is_some()) {
            return None;
        }
        let clip = self.device_clip();
        let edge = self.at.edge;
        let reach = motion.reach();
        let (scale, parent, now) = (self.scale, self.at.motion, self.frame_time);
        let surface = self.surface.as_mut()?;
        let prefer = surface.old_motions.get(surface.motions.len()).copied();
        let id = self.motion.push(parent, motion, reach, clip, edge, scale, now, surface.id.0, prefer)?;
        surface.motions.push(id);
        Some(id)
    }

    /// 在第 id 层内摆放或绘制：命中区域、实例、模糊精灵、自定义绘制都记在这一层上；
    /// 裁切区与软裁切从这里重新算起，外面的由层自己带着（绘制时记下，见 Nodes::set_entry）
    pub(crate) fn in_motion<R>(&mut self, id: u32, paint: bool, f: impl FnOnce(&mut Pane) -> R) -> R {
        if paint {
            let clip = self.device_clip();
            self.motion.set_entry(id, clip, self.at.edge, self.scale, self.frame_time);
        }
        let outer = (self.at.motion, self.at.clip, self.at.edge);
        // 内容在 x + dx 处才看得见：dx 能取到 [x0, x1] 时，静止位置在 [左 − x1, 右 − x0] 里的都可能挪进来
        let [x0, y0, x1, y1] = self.motion.reach(id);
        let c = self.cull_mask();
        self.at.clip.cull = Rect::new(Point::new(c.left() - Px(x1), c.top() - Px(y1)), Size::new(c.width + Px(x1 - x0), c.height + Px(y1 - y0)));
        self.at.clip.local = Rect::new(Point::new(Px(-1e6), Px(-1e6)), Size::new(Px(2e6), Px(2e6)));
        self.at.motion = id;
        self.at.edge = [0.0; 4];
        let scene = self.scene();
        (scene.node, scene.edge) = (id, [0.0; 4]);
        let r = f(self);
        (self.at.motion, self.at.clip, self.at.edge) = outer;
        let (node, edge) = (self.at.motion, self.at.edge);
        let scene = self.scene();
        (scene.node, scene.edge) = (node, edge);
        r
    }

    pub(super) fn paint_part(&mut self) -> &mut PaintPart {
        &mut self.surface.as_mut().expect("只能在画的时候用").paint
    }

    pub(super) fn scene(&mut self) -> &mut Scene {
        &mut self.paint_part().scene
    }

    /// 记下当前层的裁切与动画编号，由根保留其自己的输入区域。
    pub fn input_area(&self, bounds: Rect<Px>) -> InputArea {
        InputArea { bounds: bounds.intersect(&self.local_mask()), layer: self.at.motion }
    }

    /// 事件里的局部刷新归到这一层（见 request_frame）。
    pub fn dispatch_from<R>(&mut self, owner: TickHandle, f: impl FnOnce(&mut Pane) -> R) -> R {
        let old = std::mem::replace(&mut self.dispatching, owner.0);
        let result = f(self);
        self.dispatching = old;
        result
    }

    /// 这一下按下的焦点已经定了：外层不要再把焦点挪走（里层先收到按下）
    pub fn hold_focus(&mut self) {
        self.focus_held = true;
    }

    /// 这一下按下还没有里层定过焦点时，焦点给 handle，并定下来
    pub fn focus_unless_held(&mut self, handle: &FocusKey) {
        if !self.focus_held {
            self.focus(handle);
            self.focus_held = true;
        }
    }

    /// 光标、选区动过：输入法候选框要重新定位
    pub fn ime_moved(&mut self) {
        self.ime_dirty = true;
    }

    pub(super) fn with_ime(&mut self, rt: &mut Rt, f: &mut dyn FnMut(&mut dyn ImeTarget)) {
        self.with_root(|root, pane| root.with_ime(pane, rt, f));
    }
}
