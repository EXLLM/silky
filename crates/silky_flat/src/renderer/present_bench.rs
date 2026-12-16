//! 离屏模拟三张轮换的输出图，比较全屏量化、局部量化加整图复制、按每张图欠的区域补画。
//! 只有最后一种要求后端能识别每张图并保留其内容。普通交换链不能假定有这个保证。
use super::{Present, damage::Region};
use std::cell::RefCell;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Mode { Full, Copy, Repair, Merge }

fn area([.., w, h]: [u32; 4]) -> u64 {
    u64::from(w) * u64::from(h)
}

// 每张图都从最新的浮点目标取色。两块的外包矩形更便宜时合并，避免连续几帧重复着色。
fn merge(rects: &mut Vec<[u32; 4]>) {
    let mut i = 0;
    while i < rects.len() {
        let [a, b, w, h] = rects[i];
        let mut combined = false;
        for j in i + 1..rects.len() {
            let [c, d, u, v] = rects[j];
            let (x, y) = (a.min(c), b.min(d));
            let union = [x, y, (a + w).max(c + u) - x, (b + h).max(d + v) - y];
            if area(union) <= area(rects[i]) + area(rects[j]) {
                rects[i] = union;
                rects.swap_remove(j);
                combined = true;
                break;
            }
        }
        if !combined { i += 1; }
    }
}

struct Ring {
    mode: Mode,
    frames: usize,
    pixels: u64,
    images: Vec<wgpu::Texture>,
    pending: [Vec<[u32; 4]>; 3],
}

thread_local! {
    static RING: RefCell<Option<Ring>> = const { RefCell::new(None) };
}

pub(crate) fn simulate<R>(mode: Mode, run: impl FnOnce() -> R) -> R {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) { RING.set(None); }
    }
    RING.set(Some(Ring { mode, frames: 0, pixels: 0, images: Vec::new(), pending: Default::default() }));
    let _reset = Reset;
    run()
}

pub(crate) fn counts() -> (usize, u64) {
    RING.with_borrow(|r| {
        let r = r.as_ref().unwrap();
        (r.frames, r.pixels)
    })
}

pub(super) fn draw(device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, p: &Present, output: &wgpu::Texture, regions: &[Region]) -> Option<wgpu::Texture> {
    RING.with_borrow_mut(|r| {
        let r = r.as_mut()?;
        let whole = [0, 0, output.width(), output.height()];
        if r.images.first().is_none_or(|t| t.size() != output.size()) {
            r.images = (0..if r.mode == Mode::Copy { 4 } else { 3 }).map(|_| device.create_texture(&wgpu::TextureDescriptor {
                label: Some("present_bench"),
                size: output.size(), mip_level_count: 1, sample_count: 1,
                dimension: wgpu::TextureDimension::D2, format: output.format(),
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })).collect();
            r.pending = std::array::from_fn(|_| vec![whole]);
        }
        // 校验时故意改变复用顺序，稳态计时每三帧复用一次。
        let slot = [0, 1, 2, 0, 2, 0, 1, 2].get(r.frames).copied().unwrap_or(r.frames % 3);
        r.frames += 1;
        let image = &r.images[slot];
        let (dst, dirty) = match r.mode {
            Mode::Copy => (&r.images[3], &mut r.pending[..1]),
            _ => (image, &mut r.pending[..]),
        };
        for list in dirty.iter_mut() {
            if r.mode == Mode::Full || regions.iter().any(|v| v.rect.is_none()) {
                list.clear();
                list.push(whole);
            } else if list.first() != Some(&whole) {
                for rect in regions.iter().filter_map(|v| v.rect) {
                    if rect[2] != 0 && rect[3] != 0 && !list.contains(&rect) {
                        list.push(rect);
                    }
                }
            }
        }
        let rects = &mut dirty[slot % dirty.len()];
        if r.mode == Mode::Merge {
            merge(rects);
        }
        if !rects.is_empty() {
            let view = dst.create_view(&Default::default());
            if rects[0] == whole {
                p.draw(encoder, &view);
            } else {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("present_partial"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view, resolve_target: None, depth_slice: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                    })],
                    ..Default::default()
                });
                pass.set_pipeline(&p.pipeline);
                pass.set_bind_group(0, &p.target.as_ref().unwrap().2, &[]);
                for &[x, y, w, h] in rects.iter() {
                    pass.set_scissor_rect(x, y, w, h);
                    pass.draw(0..4, 0..1);
                }
            }
            r.pixels += rects.iter().copied().map(area).sum::<u64>();
            rects.clear();
        }
        if r.mode == Mode::Copy {
            encoder.copy_texture_to_texture(dst.as_image_copy(), image.as_image_copy(), image.size());
        }
        Some(image.clone())
    })
}
