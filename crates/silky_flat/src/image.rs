//! 位图：RGBA、非预乘 alpha 的一张图（与图片解码出来的一致），由渲染器按需上传成贴图。
//! 要缩小显示的大图（背景图、立绘）标成 [`Bitmap::mipmapped`]：像素改为预乘，渲染器在显卡上做 mipmap，画的时候按缩放取样

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use crate::geometry::*;

pub struct Bitmap {
    pub id: u64,
    pixels: ::image::RgbaImage,
    /// 每个像素都完全不透明：铺满窗口时，它底下的东西都不用画（见 Scene::occluder）
    opaque: bool,
    /// 见 mipmapped
    mipmapped: bool,
}

impl Bitmap {
    /// 像素是 RGBA、非预乘
    pub fn new(pixels: ::image::RgbaImage) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self { id: NEXT.fetch_add(1, Ordering::Relaxed), pixels, opaque: false, mipmapped: false }
    }

    /// 像素是 RGBA、**预乘** alpha 的大图，显示时往往要缩小：渲染器上传时在显卡上做一整串 mipmap，
    /// 画的时候按这一刻的缩放挑一级、再按剩下的倍数做三角形滤波（见 shaders.wgsl 的 sample_scaled），
    /// 不必为每种显示尺寸在 CPU 上缩一份。预乘是为了缩小时透明的邻居不把边缘染黑。不用于模糊精灵（draw_image_blurred）
    pub fn mipmapped(self) -> Self {
        Self { mipmapped: true, ..self }
    }

    pub fn is_mipmapped(&self) -> bool {
        self.mipmapped
    }

    /// 标记为完全不透明（调用方保证）
    pub fn opaque(self) -> Self {
        Self { opaque: true, ..self }
    }

    pub fn is_opaque(&self) -> bool {
        self.opaque
    }

    pub fn size(&self) -> Size<i32> {
        Size::new(self.pixels.width() as i32, self.pixels.height() as i32)
    }

    pub fn pixels(&self) -> &[u8] {
        self.pixels.as_raw()
    }
}

impl std::fmt::Debug for Bitmap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Bitmap({})", self.id)
    }
}

static RELEASED: Mutex<Vec<u64>> = Mutex::new(Vec::new());

/// 不再使用这张图：渲染器在下一帧放掉它的贴图
pub(crate) fn release(image: &Bitmap) {
    RELEASED.lock().unwrap_or_else(PoisonError::into_inner).push(image.id);
}

pub(crate) fn take_released() -> Vec<u64> {
    std::mem::take(&mut *RELEASED.lock().unwrap_or_else(PoisonError::into_inner))
}

/// 一张 iw×ih 的图按 cover 铺满 w×h（多出的部分居中裁掉）时用到的那一块：归一化的左、上、右、下。
/// 画在框上、按框取圆角（Pane::draw_image 的 uv），不必把图放大到框外再裁
pub fn cover_uv([iw, ih]: [f32; 2], [w, h]: [f32; 2]) -> [f32; 4] {
    let (ia, fa) = (iw.max(1.0) / ih.max(1.0), w.max(1e-3) / h.max(1e-3));
    if ia > fa {
        let k = fa / ia;
        [(1.0 - k) * 0.5, 0.0, (1.0 + k) * 0.5, 1.0]
    } else {
        let k = ia / fa;
        [0.0, (1.0 - k) * 0.5, 1.0, (1.0 + k) * 0.5]
    }
}

#[cfg(test)]
mod tests {
    use super::cover_uv;

    #[test]
    fn cover_uv_crops_the_longer_side() {
        assert_eq!(cover_uv([200.0, 100.0], [100.0, 100.0]), [0.25, 0.0, 0.75, 1.0], "宽的画面裁两侧");
        assert_eq!(cover_uv([100.0, 200.0], [100.0, 100.0]), [0.0, 0.25, 1.0, 0.75], "高的画面裁上下");
        assert_eq!(cover_uv([160.0, 90.0], [1600.0, 900.0]), [0.0, 0.0, 1.0, 1.0], "同比例不裁");
    }
}
