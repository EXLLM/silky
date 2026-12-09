//! 从一张图估出深度：Depth Anything V2 Small（DINOv2 ViT-S/14 编码 + DPT 解码，约 2500 万参数，Apache-2.0），
//! 自己写的 WGSL 在显卡上推理（见 net.rs）。背景图的光影（silky_sky 的 relight.rs）拿它当高度场：算法线、沿光线找遮挡。
//!
//! 权重是 jeroenvlek/depth-anything-v2-safetensors 的 depth_anything_v2_vits.safetensors（原版命名，编码器是深度任务微调过的），
//! 文件自己解析（tensors.rs），用户导入的东西一样样核对（见 check）。
//!
//! 输入按原版的做法保持宽高比：短边 518、两边都是 14 的倍数（见 input_size），位置编码按块网格插值；
//! 出来的是同样大小的相对逆深度，再拉成要的尺寸、按这张图自己的范围归一化

mod net;
mod tensors;

use std::path::Path;

/// 块的边长（像素）：输入的两边都要是它的倍数
pub const PATCH: u32 = 14;
/// 输入的短边（原版推理时的大小）
pub const SHORT: u32 = 518;
/// 输入的长边上限：再长的图短边跟着缩，记号数（注意力的开销按平方涨）有个头
pub const MAX_LONG: u32 = 1036;

const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const STD: [f32; 3] = [0.229, 0.224, 0.225];
/// 归一化时两头各丢掉这么多比例的像素：几个特别近、特别远的点不至于把整张图压扁
const CLIP: f32 = 0.01;

/// 一张深度图：0 最远、1 最近（模型给的是相对的逆深度，按这张图自己的范围拉到 0..1）
#[derive(Clone, Debug)]
pub struct Depth {
    pub width: u32,
    pub height: u32,
    pub values: Vec<f32>,
}

/// w×h 的图送进模型前缩放成多大（宽、高）：保持宽高比，短边 SHORT、长边不超过 MAX_LONG，各自取最近的 14 的倍数
pub fn input_size(w: u32, h: u32) -> (u32, u32) {
    let (w, h) = (f64::from(w.max(1)), f64::from(h.max(1)));
    let mut k = f64::from(SHORT) / w.min(h);
    if w.max(h) * k > f64::from(MAX_LONG) {
        k = f64::from(MAX_LONG) / w.max(h);
    }
    let snap = |x: f64| ((x / f64::from(PATCH)).round() as u32).max(1) * PATCH;
    (snap(w * k), snap(h * k))
}

/// 核对一份权重文件（字节）是不是这个模型的：头、张量的形状与推理要用的都在。只读数据，不建显卡上的东西
pub fn check(file: &[u8]) -> Result<(), String> {
    net::check(file)
}

pub struct Model {
    net: net::Net,
}

impl Model {
    /// 读权重（约 100 MB）、在显卡上建好推理要的东西
    pub fn load(path: &Path) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("读不了：{e}"))?;
        Ok(Self { net: net::Net::new(&bytes)? })
    }

    /// rgb：size（宽、高，见 input_size）大小的 RGB8。返回同样大小的相对逆深度（越近越大，没归一化）
    pub fn infer(&self, rgb: &[u8], size: (u32, u32)) -> Result<Vec<f32>, String> {
        let (w, h) = size;
        if w == 0 || h == 0 || w % PATCH != 0 || h % PATCH != 0 || w.max(h) > MAX_LONG.max(SHORT) * 2 || rgb.len() != (w * h * 3) as usize {
            return Err("输入的尺寸不对".into());
        }
        let img: Vec<f32> = rgb.as_chunks::<3>().0.iter().flat_map(|px| (0..3).map(move |c| (f32::from(px[c]) / 255.0 - MEAN[c]) / STD[c])).collect();
        self.net.run(&img, h / PATCH, w / PATCH)
    }

    /// 同 infer，结果拉成 out（宽、高）、归一化到 0..1
    pub fn estimate(&self, rgb: &[u8], size: (u32, u32), out: [u32; 2]) -> Result<Depth, String> {
        if out[0] == 0 || out[1] == 0 {
            return Err("输出的尺寸不对".into());
        }
        let raw = self.infer(rgb, size)?;
        let mut values = resample(&raw, size, out);
        normalize(&mut values);
        Ok(Depth { width: out[0], height: out[1], values })
    }
}

/// sw×sh 的图双线性拉成 out（按像素中心对齐）
fn resample(src: &[f32], (sw, sh): (u32, u32), out: [u32; 2]) -> Vec<f32> {
    let (sw, sh) = (sw as usize, sh as usize);
    let [w, h] = out.map(|v| v as usize);
    let at = |x: usize, y: usize| src[y.min(sh - 1) * sw + x.min(sw - 1)];
    let mut dst = Vec::with_capacity(w * h);
    for y in 0..h {
        let fy = ((y as f32 + 0.5) * sh as f32 / h as f32 - 0.5).max(0.0);
        let (y0, ty) = (fy as usize, fy.fract());
        for x in 0..w {
            let fx = ((x as f32 + 0.5) * sw as f32 / w as f32 - 0.5).max(0.0);
            let (x0, tx) = (fx as usize, fx.fract());
            let top = at(x0, y0) + (at(x0 + 1, y0) - at(x0, y0)) * tx;
            let bottom = at(x0, y0 + 1) + (at(x0 + 1, y0 + 1) - at(x0, y0 + 1)) * tx;
            dst.push(top + (bottom - top) * ty);
        }
    }
    dst
}

/// 按两头各丢掉 CLIP 的范围拉到 0..1
fn normalize(values: &mut [f32]) {
    let mut finite: Vec<f32> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if finite.is_empty() {
        values.fill(0.0);
        return;
    }
    // 只要两个分位点：两次选择（平均线性），不用整个排一遍
    let at = |q: f32| ((finite.len() - 1) as f32 * q) as usize;
    let (i, j) = (at(CLIP), at(1.0 - CLIP));
    let hi = *finite.select_nth_unstable_by(j, f32::total_cmp).1;
    let lo = *finite[..=j].select_nth_unstable_by(i, f32::total_cmp).1;
    let span = (hi - lo).max(1e-6);
    for v in values {
        *v = if v.is_finite() { ((*v - lo) / span).clamp(0.0, 1.0) } else { 0.0 };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_rejects_files_that_are_not_the_model() {
        assert!(check(&[]).is_err());
        assert!(check(&[0u8; 64]).is_err(), "头长度为 0 的不是 safetensors");
        let header = br#"{"x":{"dtype":"F32","shape":[1],"data_offsets":[0,4]}}"#;
        let mut file = (header.len() as u64).to_le_bytes().to_vec();
        file.extend_from_slice(header);
        file.extend_from_slice(&[0u8; 4]);
        assert!(check(&file).unwrap_err().contains("不是 Depth Anything V2 Small 的权重"), "少了张量的要报出来");
    }

    /// 真的权重要能通过（SILKY_DEPTH_WEIGHTS 指向 depth_anything_v2_vits.safetensors；没设时跳过）
    #[test]
    fn check_accepts_the_real_weights() {
        let Some(path) = std::env::var_os("SILKY_DEPTH_WEIGHTS") else { return };
        check(&std::fs::read(path).unwrap()).unwrap();
    }

    #[test]
    fn input_keeps_the_aspect_on_the_patch_grid() {
        assert_eq!(input_size(1000, 1000), (518, 518));
        assert_eq!(input_size(1920, 1080), (924, 518), "短边 518，长边取最近的 14 的倍数");
        assert_eq!(input_size(1080, 1920), (518, 924));
        assert_eq!(input_size(300, 200), (784, 518), "小图放大到短边 518：777 取最近的 14 的倍数");
        let (w, h) = input_size(4000, 1000);
        assert_eq!(w, MAX_LONG, "太长的图按长边封顶");
        assert_eq!((w % PATCH, h % PATCH), (0, 0));
        assert_eq!(h, 266, "短边跟着缩：1000 × 1036 / 4000 = 259 → 266");
        assert_eq!(input_size(0, 0), (518, 518));
    }

    #[test]
    fn resample_keeps_constant_and_corners() {
        let src = vec![0.5; 9];
        assert!(resample(&src, (3, 3), [7, 2]).iter().all(|v| (v - 0.5).abs() < 1e-6));
        let ramp: Vec<f32> = (0..4).map(|i| (i % 2) as f32).collect();
        assert_eq!(resample(&ramp, (2, 2), [2, 2]), vec![0.0, 1.0, 0.0, 1.0]);
        let wide: Vec<f32> = (0..6).map(|i| (i % 3) as f32).collect();
        assert_eq!(resample(&wide, (3, 2), [3, 2]), wide, "同样大小原样");
    }

    #[test]
    fn normalize_spreads_to_unit_range() {
        let mut v: Vec<f32> = (0..1000).map(|i| i as f32 * 3.0 + 7.0).collect();
        v.push(f32::NAN);
        normalize(&mut v);
        assert_eq!(v[0], 0.0);
        assert_eq!(v[999], 1.0);
        assert_eq!(v[1000], 0.0);
        assert!(v.windows(2).take(999).all(|w| w[0] <= w[1]));
    }
}
