//! 模糊（页面自定义 → 模糊）：页面背景图直接模糊；对话框、聊天输入框、设置里的输入框换成毛玻璃（透出的画面模糊）；
//! 框里的文字也能模糊。开关与 σ 都在 PageSettings 里，这里只把它们换算成各处用的玻璃与文字模糊。
//! 抽屉打开时底下的虚化是另一回事，见 depth.rs

use std::sync::Arc;
use std::time::Instant;

use crate::data::store::{GlassSettings, PageSettings, Surface};
use crate::gpu::{Backdrop, Custom, GlassLook};
use crate::motion::spring::{Damping, Spring};
use crate::theme::look;

/// 页面背景模糊开关之间过渡的弹簧：约 0.4s 落定
const FADE_OMEGA: f32 = 14.0;

/// 框的模糊 σ（逻辑像素）：开关关着，或者不是这三类框时为 None
fn box_sigma(surface: Surface) -> Option<f32> {
    let p = look();
    let (on, sigma) = match surface {
        Surface::User | Surface::Reply => (p.blur_dialog, p.blur_dialog_sigma),
        Surface::Input => (p.blur_input, p.blur_input_sigma),
        Surface::SettingsInput => (p.blur_field, p.blur_field_sigma),
        _ => return None,
    };
    on.then_some(sigma)
}

/// 这一块框的玻璃：模糊开着时换成模糊的玻璃，否则同 GlassLook::of
pub(crate) fn glass_of(settings: &GlassSettings, surface: Surface) -> Option<GlassLook> {
    match box_sigma(surface) {
        Some(sigma) => GlassLook::blurred(settings, surface, sigma),
        None => GlassLook::of(settings, surface),
    }
}

/// 框里文字的模糊 σ（逻辑像素）：开着时对话框、输入框、设置输入框里的字都按它模糊
pub(crate) fn text_sigma() -> Option<f32> {
    let p = look();
    p.blur_text.then_some(p.blur_text_sigma)
}

/// 页面背景图的模糊：盖在此前画好的背景图上，把整张图模糊。窗口画面不能拷贝的环境（见 backdrop_supported）里不做。
/// 开关一拨（恢复默认也是）不是一下子全糊或全清，那样整张图闪一下：模糊的画面按不透明度盖上去、撤下来，与抽屉的虚化同一个办法。
/// 模糊强度不跟着走：渐隐途中恢复了默认的强度，这层只淡出，不换样子
pub(crate) struct PageBlur {
    /// 盖上去多少，按时间求值
    k: Spring,
    sigma: f32,
    /// 上一次跟上设置的动画时间：这一帧按它画
    at: f64,
}

impl PageBlur {
    pub(crate) fn new(p: &PageSettings) -> Self {
        Self { k: Spring::rest(if p.blur_bg { 1.0 } else { 0.0 }, FADE_OMEGA, Damping::Critical, 1e-3), sigma: p.blur_bg_sigma, at: f64::NEG_INFINITY }
    }

    /// 跟上此刻的设置，返回是否还需要下一帧
    pub(crate) fn step(&mut self, p: &PageSettings, wall: Instant) -> bool {
        if p.blur_bg {
            self.sigma = p.blur_bg_sigma;
        }
        self.at = silky_flat::ease::secs(wall);
        self.k.aim(if p.blur_bg { 1.0 } else { 0.0 }, self.at);
        !self.k.settled(self.at)
    }

    fn alpha(&self) -> f32 {
        self.k.value(self.at).clamp(0.0, 1.0)
    }

    pub(crate) fn background(&self, scale: f32) -> Option<Custom> {
        let a = self.alpha();
        if a <= 0.0 || !silky_flat::renderer::backdrop_supported() {
            return None;
        }
        Some(Custom::new(Arc::new(Backdrop::new(self.sigma * scale, a, [0.0; 4]))))
    }
}

#[cfg(test)]
mod tests {
    use super::PageBlur;
    use crate::data::store::PageSettings;
    use std::time::Duration;

    #[test]
    fn switching_off_fades_and_keeps_its_strength() {
        let mut on = PageSettings::default();
        (on.blur_bg, on.blur_bg_sigma) = (true, 30.0);
        let mut off = PageSettings::default();
        off.blur_bg = false;
        let mut b = PageBlur::new(&on);
        let t0 = silky_flat::now();
        assert!(!b.step(&on, t0), "没变：不要帧");
        assert_eq!(b.alpha(), 1.0);
        assert!(b.step(&off, t0));
        assert!(b.alpha() > 0.9, "关掉的那一帧还是模糊的，不闪");
        let mut t = t0;
        for _ in 0..12 {
            t += Duration::from_micros(16_667);
            b.step(&off, t);
        }
        assert!(b.alpha() > 0.0 && b.alpha() < 0.9, "渐隐途中：{}", b.alpha());
        assert_eq!(b.sigma, 30.0, "渐隐时强度不变");
        for _ in 0..120 {
            t += Duration::from_micros(16_667);
            b.step(&off, t);
        }
        assert_eq!(b.alpha(), 0.0);
        assert!(!b.step(&off, t));
    }
}
