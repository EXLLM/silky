//! 抽屉打开时主界面的“景深”：主界面整体背离抽屉平移、变暗，内容被柔和地虚化。对应的 CSS：
//! ```css
//! body.open .app { transform: translateX(-70px); filter: brightness(.85); }
//! .scrim { background: rgba(8,8,12,.35); backdrop-filter: blur(24px); }   /* opacity 随抽屉 0 → 1 */
//! ```
//! 主界面始终按窗口原尺寸铺满、只做平移：平移露出的一侧恰好被抽屉盖住，四周不会空出背景。
//! 旧实现模仿 `scale(.93)` 把卡片四边向内收、内容不缩放只裁剪，看上去就是对话页上下空出两条、
//! 左右变窄；抽屉与卡片的大阴影也一并去掉了（它们还是抽屉动画期间最重的几块高斯填充）。
//!
//! 对话页：文字与气泡、对话框一起淡出，不留排版（见 text_fade）。
//! 视觉小说的舞台与对话页的背景图才模糊整个画面。
//! CSS 里遮罩的模糊半径固定、只有不透明度在变，看到的其实是清晰画面与模糊画面的交叉淡化：
//! - 窗口画面能拷贝时（见 backdrop_blur）就照做：遮罩底下画一层背景虚化（gpu::Backdrop），
//!   把此前画好的整个画面拷出来、高斯模糊、按抽屉进度盖回去。主界面的内容照常清晰地画；
//! - 否则（窗口画面不能拷贝的 GL 环境，比如 Android 模拟器）模糊画面用高斯阴影近似：主界面的内容自己淡出，
//!   每个气泡、每段文字换成一块同形状、按 σ 柔化的色块（`paint_blob`），由着色器解析计算，平滑无颗粒。

use std::cell::Cell;

use silky_flat::*;

use super::tween::Tween;
use crate::gpu::Custom;
use crate::theme::look;

/// 一帧的景深参数。progress 为两侧抽屉进度（已按 --ease 缓动）
#[derive(Clone, Copy, Debug)]
pub(crate) struct Depth {
    /// 0 = 抽屉全部收起，1 = 完全打开
    pub(crate) p: f32,
    /// 主界面的水平平移（px）
    pub(crate) dx: f32,
}

impl Depth {
    pub(crate) fn new(left: f32, right: f32) -> Self {
        Self {
            p: left.max(right).clamp(0.0, 1.0),
            // 左抽屉把主界面推向右侧，右抽屉推向左侧。抽屉露出的宽度 p·w 总不小于平移量 p·70，空出的一侧始终被盖住
            dx: look().shift * (left - right).clamp(-1.0, 1.0),
        }
    }

    pub(crate) fn active(&self) -> bool {
        self.p > 1e-3
    }

    /// brightness(.85)
    pub(crate) fn dim(&self) -> Hsl {
        hsl(0.0, 0.0, 0.0, look().dim * self.p)
    }

    /// 抽屉完全打开时的压暗与遮罩（不透明度交给按进度求值的层，见 DrawerCurve::motion）
    pub(crate) fn full() -> Self {
        Self { p: 1.0, dx: 0.0 }
    }

    pub(crate) fn scrim(&self) -> Hsl {
        self.scrim_rgba().into()
    }

    /// 主界面压暗、盖上遮罩之后，画面 = a·原样 + rgb（见 GlassLook::unveil）
    pub(crate) fn unveil(&self) -> [f32; 4] {
        let s = self.scrim_rgba();
        [s.r * s.a, s.g * s.a, s.b * s.a, (1.0 - look().dim * self.p) * (1.0 - s.a)]
    }

    fn scrim_rgba(&self) -> Srgba {
        Srgba { r: 8.0 / 255.0, g: 8.0 / 255.0, b: 12.0 / 255.0, a: look().scrim * self.p }
    }
}

/// 两侧抽屉开合的进度曲线（动画时间 now 时的样子）：景深按它求值。
/// 抽屉开合期间沿用未变的场景，按时刻重放主界面的让开、压暗、遮罩和淡出（见 silky_flat 的 motion.rs）。
/// 都包在按这条曲线求值的层里（见 motion）；参数随进度变的自定义绘制（抽屉底下玻璃的 unveil）按 PrimitiveInfo::elapsed 求值
#[derive(Clone, Copy)]
pub(crate) struct DrawerCurve {
    pub(crate) left: Tween,
    pub(crate) right: Tween,
    pub(crate) now: f64,
}

impl DrawerCurve {
    /// 两侧在 now 之后 t 秒的进度
    pub(crate) fn at(&self, t: f64) -> (f32, f32) {
        (self.left.value(self.now + t), self.right.value(self.now + t))
    }

    /// now 之后 t 秒的景深
    pub(crate) fn depth(&self, t: f64) -> Depth {
        let (l, r) = self.at(t);
        Depth::new(l, r)
    }

    /// 按这条曲线逐帧求值的一层：pose 的参数是两侧的进度
    pub(crate) fn motion(&self, pose: impl Fn(f32, f32) -> Pose + 'static) -> Motion {
        let c = *self;
        Motion::new(self.left.end().max(self.right.end()) - self.now, move |t| {
            let (l, r) = c.at(t);
            pose(l, r)
        })
    }
}

thread_local! {
    /// 主界面此刻有要一起模糊的画面：(视觉小说的舞台（静态立绘、动态角色）, 对话页的背景图)
    static STAGE: Cell<(bool, bool)> = const { Cell::new((false, false)) };
}

/// 根视图逐帧告知舞台与背景图是否可见
pub(crate) fn set_stage(vn: bool, image: bool) {
    STAGE.with(|s| s.set((vn, image)));
}

/// 此刻这一页的模糊开关（页面自定义）：视觉小说与普通对话页各管各的
fn blur_enabled() -> bool {
    let p = look();
    if STAGE.with(Cell::get).0 { p.vn_blur } else { p.chat_blur }
}

/// 此刻这一页的模糊强度（高斯 σ，Shade 的 blur 即 σ，CSS 的模糊半径是 2σ）
fn blur_sigma() -> f32 {
    let p = look();
    if STAGE.with(Cell::get).0 { p.vn_blur_sigma } else { p.chat_blur_sigma }
}

/// 输入框周围的雾：模糊的 σ（px）
const MIST_SIGMA: f32 = 5.0;
/// 雾从顶边渐渐模糊下去的这段有多高（px）：比消息渐隐的那段长一倍，过了输入框的上半才模糊到顶，看不出从哪里开始变糊
const MIST_RISE: f32 = 84.0;
/// 只模糊消息时的 σ（px）、消息渐隐这一段的多高处模糊到顶。画的只有消息，背景图上没有线要藏，不必缓那么长
const MSG_MIST_SIGMA: f32 = 3.0;
const MSG_MIST_RISE: f32 = 0.6;

/// 只有舞台与背景图需要真正模糊整个画面（且窗口画面能拷贝，见模块说明）；没有背景图的对话页是灰色的排版
pub(crate) fn backdrop_blur() -> bool {
    let (vn, image) = STAGE.with(Cell::get);
    (vn || image) && blur_enabled() && silky_flat::renderer::backdrop_supported()
}

/// 主界面的内容自己要画的虚化程度：有背景虚化时为 0（整个画面一起被模糊），关掉模糊时也是 0，否则就是抽屉进度
pub(crate) fn veil(p: f32) -> f32 {
    if blur_enabled() && !backdrop_blur() {
        p
    } else {
        0.0
    }
}

/// 对话页的内容淡出的程度：抽屉打开、模糊开着时文字与框一起淡掉，不留排版，只剩模糊的背景。
/// 视觉小说的舞台与对白一起模糊，不走这里
pub(crate) fn text_fade(p: f32) -> f32 {
    if blur_enabled() && !STAGE.with(Cell::get).0 {
        p
    } else {
        0.0
    }
}

/// 浮在整个界面上的卡片（文件预览、选取复制）底下的背景虚化：与抽屉同一套，按卡片的进度盖上去，遮罩的颜色一并画出。
/// 这一页的模糊关着、或窗口画面不能拷贝时为 None（调用方照旧画半透明的遮罩）
pub(crate) fn overlay_backdrop(p: f32, scale_factor: f32) -> Option<Custom> {
    (p > 1e-3 && blur_enabled() && silky_flat::renderer::backdrop_supported()).then(|| backdrop_draw(&Depth { p, dx: 0.0 }, scale_factor))
}

/// 遮罩底下的背景虚化：模糊此前画好的整个画面，按抽屉进度盖上去（backdrop_blur 为真时才用）。
/// 遮罩的颜色由它一并画出（与模糊画面在浮点里合成再抖动），遮罩这时只管点击、不画底色
pub(crate) fn backdrop_draw(depth: &Depth, scale_factor: f32) -> Custom {
    let s = depth.scrim_rgba();
    Custom::new(std::sync::Arc::new(crate::gpu::Backdrop::new(blur_sigma() * scale_factor, depth.p, [s.r * s.a, s.g * s.a, s.b * s.a, s.a])))
}

/// 输入框周围的雾（页面自定义 → 模糊）：消息滑向输入框时越来越糊，同时淡成背景（soft_edges），不是被一条线切开。
/// 放在消息区之后、输入框之前，模糊的是此前画好的消息与背景图。从渐隐开始的地方往下一路铺到窗口底边：
/// 底下没有清晰的背景图，就没有分割线。窗口画面拷不出来时（模拟器的 GL）只剩淡出
pub(crate) fn input_mist(scale_factor: f32) -> Option<Custom> {
    (look().blur_mist && silky_flat::renderer::backdrop_supported())
        .then(|| Custom::new(std::sync::Arc::new(crate::gpu::Backdrop::rising(MIST_SIGMA * scale_factor, MIST_RISE * scale_factor))))
}

/// 只模糊消息（页面自定义 → 模糊）：(画在消息之前的一层, 画在消息之后的一层)，两层铺同一块，见 gpu::msg_mist
pub(crate) fn message_mist(scale_factor: f32) -> Option<(Custom, Custom)> {
    (look().blur_mist_msg && silky_flat::renderer::backdrop_supported()).then(|| crate::gpu::MsgMist::layers(MSG_MIST_SIGMA * scale_factor, MSG_MIST_RISE))
}

/// 虚化后的色块：按模糊强度用高斯阴影画出来，内部不挖空，随后绘制的清晰内容会盖在它上面
pub(crate) fn paint_blob(pane: &mut Pane, b: Rect<Px>, color: Hsl, radius: Px) {
    let blob = Shade { color, dx: Px(0.0), dy: Px(0.0), blur: Px(blur_sigma()), spread: Px(0.0) };
    pane.draw_shades(b, Radii::all(radius).clamped_to(b.size()), &[blob]);
}

#[cfg(test)]
mod tests {
    use super::Depth;

    /// 默认的页面自定义：translateX(∓70px)
    const DEPTH_SHIFT: f32 = 70.0;

    #[test]
    fn depth_is_identity_when_closed_and_shifts_away_from_drawer() {
        let z = Depth::new(0.0, 0.0);
        assert!(!z.active());
        assert_eq!((z.p, z.dx), (0.0, 0.0));

        let r = Depth::new(0.0, 1.0);
        assert_eq!(r.dx, -DEPTH_SHIFT, "右抽屉把主界面推向左侧，且不缩放");
        assert_eq!(Depth::new(1.0, 0.0).dx, DEPTH_SHIFT, "左抽屉推向右侧");
        assert!((r.scrim().a - 0.0).abs() < 1e-6);
        // 抽屉宽 min(0.88·vw, 400)（见 root.rs）：手机竖屏到桌面窗口，任何进度下抽屉露出的宽度都盖得住平移空出的一侧
        for vw in [320.0_f32, 375.0, 460.0, 2000.0] {
            let w = (0.88 * vw).min(400.0);
            for i in 0..=10 {
                let p = i as f32 / 10.0;
                assert!(p * w >= Depth::new(0.0, p).dx.abs());
            }
        }
    }
}
