//! 材质图（actor.wgsl 的 material_t）：预乘 alpha 的 RGBA8，r 皮肤、g 头发、b 光滑的（眼睛、宝石、金属件），a 覆盖度；
//! rgb 除以 a 是各自的份量，剩下的是布料。2D Rig 按网格、部件的名字认（silky_rig 的 material.rs，画在离屏的材质图里），
//! 立绘只有一张图，这里按颜色认得出的只有皮肤：动画立绘的皮肤是很窄的一段颜色（偏橙的色相、不太饱和、亮）。
//! 头发、眼睛什么颜色都有，单凭颜色分不出，立绘上都当布料。
//!
//! 颜色取去光之后的（delight.rs）：皮肤的阴影偏粉、偏暗，去光之前一半认不出

/// 皮肤的色相（度）：完全算的一段，再往外各渐变 FADE 到 0。粉一点的皮肤在 0 度两边，金发在 45 度上下（不算）
const HUE: (f32, f32) = (4.0, 32.0);
const HUE_FADE: f32 = 12.0;
/// 饱和度（HSV）：太白（白衣服）、太艳（橙色的布、头发）都不是
const SAT: (f32, f32) = (0.08, 0.5);
const SAT_FADE: f32 = 0.06;
/// 明度：深色皮肤到 0.35 都算，再暗是阴影、线稿
const VAL_MIN: f32 = 0.35;
const VAL_FADE: f32 = 0.1;

/// 一个颜色（直的 sRGB）有几成像皮肤
pub fn skin_likeness(c: [u8; 3]) -> f32 {
    let [r, g, b] = c.map(|v| f32::from(v) / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    if max <= 0.0 || max == min {
        return 0.0;
    }
    let sat = (max - min) / max;
    let d = max - min;
    let mut hue = if max == r {
        60.0 * ((g - b) / d)
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    if hue > 180.0 {
        hue -= 360.0;
    }
    let band = |v: f32, (lo, hi): (f32, f32), fade: f32| ((v - (lo - fade)) / fade).clamp(0.0, 1.0) * (((hi + fade) - v) / fade).clamp(0.0, 1.0);
    band(hue, HUE, HUE_FADE) * band(sat, SAT, SAT_FADE) * ((max - (VAL_MIN - VAL_FADE)) / VAL_FADE).clamp(0.0, 1.0)
}

/// 立绘（直的 sRGB RGBA，去光之后的）的材质图：预乘的 RGBA8（见模块说明）
pub fn sprite_materials(rgba: &[[u8; 4]]) -> Vec<[u8; 4]> {
    rgba.iter()
        .map(|p| {
            let skin = skin_likeness([p[0], p[1], p[2]]) * f32::from(p[3]);
            [skin.round() as u8, 0, 0, p[3]]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anime_skin_tones_are_skin() {
        // 白皙、常见、粉一些、小麦色、深一些
        for c in [[255, 236, 224], [250, 214, 190], [252, 220, 214], [222, 170, 128], [160, 108, 80]] {
            assert!(skin_likeness(c) > 0.8, "{c:?} = {}", skin_likeness(c));
        }
    }

    #[test]
    fn hair_cloth_and_lines_are_not_skin() {
        // 金发、橙发、红布、蓝布、白衬衫、灰、黑线稿、深棕线稿、紫色
        for c in [[250, 230, 150], [235, 120, 50], [200, 40, 40], [60, 90, 200], [250, 250, 252], [128, 128, 132], [20, 18, 24], [60, 36, 30], [180, 120, 220]] {
            assert!(skin_likeness(c) < 0.2, "{c:?} = {}", skin_likeness(c));
        }
    }

    #[test]
    fn map_is_premultiplied_and_keeps_coverage() {
        let m = sprite_materials(&[[250, 214, 190, 255], [250, 214, 190, 128], [60, 90, 200, 255], [0, 0, 0, 0]]);
        assert!(m[0][0] > 230 && m[0][3] == 255);
        assert!(m[1][0] <= 128 && m[1][0] > 110 && m[1][3] == 128);
        assert_eq!(m[2], [0, 0, 0, 255]);
        assert_eq!(m[3], [0, 0, 0, 0]);
    }
}
