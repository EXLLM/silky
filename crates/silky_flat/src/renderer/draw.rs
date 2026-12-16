//! 主渲染：一帧的绘制，按批次画，遇到背景拷贝时分段。

use std::sync::Arc;
use std::time::Instant;

use crate::atlas::GlyphAtlas;
use crate::sway::NodeGpu;
use crate::scene::{AuxTexture, Batch, Instance, Scene};
use super::blur::Src;
use super::damage::Plan;
use super::surface::AcquireOutcome;

use super::*;

/// 帧画完的结果
pub(crate) enum DrawOutcome {
    Presented,
    /// 没能取到交换链图像（窗口被遮住、尺寸刚变）：retry 为 true 时可再试一帧
    Skipped { retry: bool },
}

impl Renderer {
    /// 画一帧。clear 为底色（不透明窗口一般是界面背景色）；pre_present 在真的呈现之前调用（见 NativePane::pre_present）
    /// ahead：画完先不呈现，留给下一次 present_ahead（见 Pane 的 AheadPacing）
    /// replay：scene 是上一帧画过的那一份（见 Pane::replay_frames）：实例、路径、模糊精灵都留在显卡上，不必再传一遍
    /// nodes：各层动画此刻的值（见 motion.rs），第 0 层是不动的根；now：这一帧的时刻
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw(&mut self, scene: &mut Scene, nodes: &[NodeGpu], now: Instant, atlas: &mut GlyphAtlas, clear: crate::Srgba, ahead: bool, replay: bool, pre_present: impl FnOnce()) -> DrawOutcome {
        let mut lap = profile::Lap::start();
        let frame = match self.acquire() {
            AcquireOutcome::Frame(f) => f,
            AcquireOutcome::Retry => return DrawOutcome::Skipped { retry: true },
            AcquireOutcome::Parked => return DrawOutcome::Skipped { retry: false },
        };
        lap.lap(profile::Phase::Acquire);
        self.refresh_shaders();
        self.frame += 1;
        let frame_no = self.frame;
        let gpu = self.gpu.clone();
        let (device, queue) = (&gpu.device, &gpu.queue);
        let viewport = [frame.texture().width(), frame.texture().height()];
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("frame") });
        if let Some(t) = &mut self.timer {
            t.stamp(&mut encoder, 0);
        }
        self.write_globals(queue, viewport);
        self.now = now;
        let nodes = &nodes[..nodes.len().min(crate::sway::MAX_NODES)];
        self.write_nodes(queue, nodes);
        atlas.set_limit(device.limits().max_texture_dimension_2d);
        let blur_invalid = self.upload_atlas(&mut encoder, atlas) && self.blur.atlas_written();
        let wall = Instant::now();
        self.upload_scene_images(&mut encoder, scene, wall);
        self.touch_scene_images(scene, wall);
        let missing = scene.batches.iter().filter(|b| matches!(b, Batch::Instances { aux: AuxTexture::Image(id), .. } if !self.images.contains_key(id))).count();
        let trimmed = std::mem::take(&mut self.trimmed);
        let unchanged = replay && !trimmed;
        if !unchanged {
            let span = self.timer.as_mut().and_then(|t| t.span_begin(&mut encoder, "paths"));
            self.paths.prepare(device, queue, &mut encoder, &self.aux_layout, scene);
            if let Some(t) = &mut self.timer { t.span_end(&mut encoder, span); }
        }
        lap.lap(profile::Phase::Upload);
        if !unchanged || blur_invalid {
            self.prepare_blur(device, queue, &mut encoder, scene);
        }
        lap.lap(profile::Phase::Blur);
        if profile::enabled() { profile::take_flat_bytes(); }
        self.sync_flat_layers(device, queue, scene, frame_no, &mut lap);
        if let Some(t) = &mut self.timer {
            t.stamp(&mut encoder, 1);
        }
        self.prepare_customs(device, queue, &mut encoder, scene, nodes, frame_no, &mut lap);
        if let Some(t) = &mut self.timer {
            t.stamp(&mut encoder, 2);
        }

        self.upload_instances(device, queue, scene, unchanged);
        lap.lap(profile::Phase::Upload);

        let occluder = scene.occluder(viewport.map(|v| v as f32));
        let mut clear = occluder.and_then(|o| o.clear).map_or(clear, |[r, g, b]| crate::Srgba { r, g, b, a: 1.0 });
        self.note_repaint(atlas, missing);
        // 只重画变了的那一块（见 damage.rs）。直接画进交换链的不行：它的图像轮换，里面不是上一帧
        let mut batches = damage::visible(scene, occluder);
        if let Some(Batch::Flat { index }) = batches.first() {
            let f = &scene.flats[*index];
            if f.range.len() == 1 {
                let layer = f.layer.borrow();
                if let Some(color) = super::flat::background(&layer, f.range.start, viewport) {
                    clear = color;
                    batches.to_mut().remove(0);
                }
            }
        }
        let exposure = self.exposure.as_mut().and_then(|e| e.prepare(scene, &batches, nodes, now, viewport));
        // 时间核本身会变，不能复用上一帧含有尾迹的局部重绘结果。
        let plan = if exposure.is_some() {
            self.painted.forget();
            Plan::WHOLE
        } else if self.present.is_some() { self.plan(scene, &batches, nodes, clear, viewport, replay) } else { Plan::WHOLE };
        lap.lap(profile::Phase::Plan);
        let damage = plan.region;
        let mut regions = std::mem::take(self.painted.regions());
        if regions.is_empty() {
            regions.push(damage::Region { rect: damage, solid: None });
        }

        // 主渲染的目标：有浮点目标时画在它里面，最后再贴进交换链
        let target = self.present.as_mut().map(|p| p.target(device, viewport));
        let surface_view;
        let (target_tex, view) = match &target {
            Some((texture, view)) => (texture, view),
            None => {
                surface_view = frame.texture().create_view(&Default::default());
                (frame.texture(), &surface_view)
            }
        };
        let stride = size_of::<Instance>() as u64;
        let mut first = true;
        let mut b = if plan.start == 0 { 0 } else { damage::split(batches.to_mut(), plan.start) };
        let mut save = plan.save.map(|at| damage::split(batches.to_mut(), at));
        if let Some(p) = self.present.as_ref().filter(|_| plan.start > 0 && !plan.nothing()) {
            p.restore(&mut encoder, damage.unwrap_or([0, 0, viewport[0], viewport[1]]));
        }
        // 这一帧里已经拷过背景的自定义绘制（第二轮画到它时不再拷）
        let mut backdrops_done: Vec<usize> = Vec::new();
        let flats = exposure.as_ref().map_or(scene.flats.as_slice(), |f| &f.flats);
        let batches = exposure.as_ref().map_or(batches.as_ref(), |f| &f.batches);
        let mut runs = exposure.iter().flat_map(|f| f.runs.iter()).peekable();
        while !plan.nothing() {
            // 画到下一个要背景的自定义绘制（或要存档的地方）为止
            let load = if first && damage.is_none() && plan.start == 0 {
                wgpu::LoadOp::Clear(wgpu::Color { r: f64::from(clear.r), g: f64::from(clear.g), b: f64::from(clear.b), a: f64::from(clear.a) })
            } else {
                wgpu::LoadOp::Load
            };
            let wipe = damage.is_some() && plan.start == 0 && first;
            first = false;
            let limit = runs.peek().map_or(batches.len(), |r| r.start);
            let (next_b, stop) = self.record_main_pass(&mut encoder, view, load, wipe, &regions, viewport, clear, scene, flats, nodes, &batches[..limit], b, save, &backdrops_done, device, queue, stride);
            if stop.is_none() && next_b == limit && let Some(run) = runs.next() {
                b = run.end;
                let Some(rect) = exposure.as_ref().unwrap().rect(run, scene, nodes, viewport) else { continue };
                // 要背景的曝光层总从该批次开始。先拷主目标，再把滤镜结果画进透明层。
                if let Batch::Custom { index } = batches[run.start]
                    && self.copyable && scene.customs[index].draw.backdrop() {
                    self.draw_backdrop(&mut encoder, target_tex, device, queue, scene, nodes, index, frame_no, gpu.scratch_format);
                    backdrops_done.push(index);
                }
                let source = self.exposure.as_mut().unwrap().gpu.get_or_insert_with(|| exposure::gpu::Gpu::new(device, self.render_format, viewport)).source.clone();
                self.record_main_pass(&mut encoder, &source, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), false, &regions, viewport, clear, scene, flats, nodes, &batches[..b], run.start, None, &backdrops_done, device, queue, stride);
                self.exposure.as_ref().unwrap().gpu.as_ref().unwrap().composite(device, &mut encoder, view, &run.kernel, rect);
                continue;
            }
            b = next_b;
            if stop.is_none() && save.take_if(|at| *at == b).is_some() {
                if let Some(p) = &mut self.present {
                    p.save(device, &mut encoder, damage);
                }
                continue;
            }
            let Some(index) = stop else { break };
            self.draw_backdrop(&mut encoder, target_tex, device, queue, scene, nodes, index, frame_no, gpu.scratch_format);
            backdrops_done.push(index);
        }
        if let Some(t) = &mut self.timer {
            t.stamp(&mut encoder, 3);
        }
        let present = self.present.as_ref();
        #[cfg(test)]
        let present = present.filter(|p| {
            if let Some(image) = super::present_bench::draw(device, &mut encoder, p, frame.texture(), &regions) {
                self.offscreen = Some(image);
                return false;
            }
            true
        });
        if let Some(p) = present {
            p.draw(&mut encoder, &frame.texture().create_view(&Default::default()));
        }
        self.uniforms.flush();
        if let Some(t) = &mut self.timer {
            t.stamp(&mut encoder, 4);
            t.end(&mut encoder);
        }
        lap.lap(profile::Phase::Record);
        let commands = encoder.finish();
        lap.lap(profile::Phase::Finish);
        queue.submit([commands]);
        if let Some(t) = &mut self.timer {
            t.submitted();
        }
        lap.lap(profile::Phase::Submit);
        if profile::enabled() {
            profile::scene(profile::SceneStats {
                instances: scene.instances.len() as u32,
                glyphs: scene.instances.iter().filter(|i| i.params[0] == crate::scene::kind::MONO || i.params[0] == crate::scene::kind::COLOR).count() as u32,
                flat: scene.flats.iter().map(|f| f.range.end - f.range.start).sum(),
                blurred: scene.blurred.len() as u32,
                customs: scene.customs.len() as u32,
                batches: scene.batches.len() as u32,
                painted: regions.iter().map(|r| r.rect.map_or(100.0, |[.., w, h]| 100.0 * w as f32 * h as f32 / (viewport[0] as f32 * viewport[1] as f32))).sum(),
                flat_bytes: profile::take_flat_bytes(),
                upload_bytes: if unchanged { 0 } else { std::mem::size_of_val(scene.instances.as_slice()) as u64 },
            });
        }
        regions.clear();
        *self.painted.regions() = regions;
        if ahead {
            self.ahead = Some(frame);
        } else {
            pre_present();
            self.present_image(frame);
        }
        lap.lap(profile::Phase::Present);
        DrawOutcome::Presented
    }

    /// 视口变了才重写全局参数
    fn write_globals(&mut self, queue: &wgpu::Queue, viewport: [u32; 2]) {
        if self.globals_for != viewport {
            self.globals_for = viewport;
            queue.write_buffer(
                &self.globals_buf,
                0,
                bytemuck::bytes_of(&Globals { viewport: viewport.map(|v| v as f32), pad: [0.0; 2], text_bias: TEXT_BIAS }),
            );
        }
    }

    /// 动画的节点值变了才传上去
    fn write_nodes(&mut self, queue: &wgpu::Queue, nodes: &[NodeGpu]) {
        let common = self.nodes_written.len().min(nodes.len());
        let first = (0..common).find(|&i| self.nodes_written[i] != nodes[i]);
        let start = match first {
            Some(i) => i,
            None if nodes.len() > common => common,
            None => {
                self.nodes_written.truncate(nodes.len());
                return;
            }
        };
        let end = if nodes.len() > common {
            nodes.len()
        } else {
            (start + 1..common).rfind(|&i| self.nodes_written[i] != nodes[i]).map_or(start + 1, |i| i + 1)
        };
        let stride = std::mem::size_of::<NodeGpu>();
        queue.write_buffer(&self.nodes_buf, (start * stride) as u64, bytemuck::cast_slice(&nodes[start..end]));
        self.nodes_written.truncate(start);
        self.nodes_written.extend_from_slice(&nodes[start..]);
    }

    /// 这一帧新用到的图片传上显卡
    fn upload_scene_images(&mut self, encoder: &mut wgpu::CommandEncoder, scene: &mut Scene, wall: Instant) {
        let mut images = std::mem::take(&mut scene.images);
        self.upload_images(&mut *encoder, &images, wall);
        // 传上去之后就不再抓着图片（解码出来的像素要能及时放掉），容量留给下一帧，不用从头一点点扩
        images.clear();
        scene.images = images;
        for s in &scene.blurred {
            if let crate::scene::BlurSource::Image(img) = &s.source {
                self.upload_images(&mut *encoder, std::slice::from_ref(img), wall);
            }
        }
    }

    /// 记下各批次用到的图片此刻被用上了，再按期淘汰
    fn touch_scene_images(&mut self, scene: &Scene, wall: Instant) {
        // 重放的帧（见 Pane::replay_frames）不重建 scene.images，这些图一样在用
        for b in &scene.batches {
            if let Batch::Instances { aux: AuxTexture::Image(id), .. } = b
                && let Some(t) = self.images.get_mut(id)
            {
                t.last_used = wall;
                t.frame = self.frame;
            }
        }
        self.evict_images(wall);
    }

    /// 模糊需要的源贴图：场景重画或字形贴图更新后准备。
    fn prepare_blur(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder, scene: &Scene) {
        let (mono, color, images) = (&self.mono, &self.color, &self.images);
        self.blur.prepare(device, queue, encoder, &scene.blurred, |src| match src {
            Src::Mono => Some(&mono.view),
            Src::Color => Some(&color.view),
            Src::Image(id) => images.get(&id).map(|t| &t.view),
        });
    }

    /// 路径的 uv 回填好了才传
    fn sync_flat_layers(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, scene: &Scene, frame_no: u64, lap: &mut profile::Lap) {
        self.flats.begin(frame_no);
        for f in &scene.flats {
            self.flats.sync(device, queue, &mut f.layer.borrow_mut(), frame_no);
        }
        lap.lap(profile::Phase::Upload);
    }

    /// 自定义绘制的 prepare 阶段（在主渲染之前）
    #[allow(clippy::too_many_arguments)]
    fn prepare_customs(&mut self, device: &Arc<wgpu::Device>, queue: &Arc<wgpu::Queue>, encoder: &mut wgpu::CommandEncoder, scene: &Scene, nodes: &[NodeGpu], frame_no: u64, lap: &mut profile::Lap) {
        for item in &scene.customs {
            let info = self.info(item, nodes);
            let span = self.timer.as_mut().and_then(|t| t.span_begin(&mut *encoder, item.draw.label()[0]));
            item.draw.prepare(&mut PrepareContext { device, queue, encoder: &mut *encoder, info, frame: frame_no, timer: self.timer.as_mut() });
            if let Some(t) = &mut self.timer {
                t.span_end(&mut *encoder, span);
            }
        }
        lap.lap(profile::Phase::Custom);
    }

    /// 实例缓冲不够大就换一个更大的，再把实例写进去
    fn upload_instances(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, scene: &Scene, unchanged: bool) {
        let bytes: &[u8] = bytemuck::cast_slice(&scene.instances);
        if !bytes.is_empty() && !unchanged {
            if self.instances.as_ref().is_none_or(|b| b.size() < bytes.len() as u64) {
                self.instances = Some(device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("instances"),
                    size: (bytes.len() as u64).next_power_of_two().max(64 * 1024),
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
            }
            queue.write_buffer(self.instances.as_ref().expect("created"), 0, bytes);
        }
    }

    /// 场景看不出来、画面却会变的：字形、路径、图片的贴图里换了内容，着色器换了
    fn note_repaint(&mut self, atlas: &GlyphAtlas, missing: usize) {
        let stamps = (atlas.generation, silky_shader::generation(), missing);
        if std::mem::replace(&mut self.stamps, stamps) != stamps || self.paths.take_reused() {
            self.painted.forget();
        }
    }

    /// 主渲染的一趟：画到下一个要背景的自定义绘制（或要存档的地方）为止。返回画到的批次号与停下的自定义绘制号
    #[allow(clippy::too_many_arguments)]
    fn record_main_pass(&mut self, encoder: &mut wgpu::CommandEncoder, view: &wgpu::TextureView, load: wgpu::LoadOp<wgpu::Color>, wipe: bool, regions: &[damage::Region], viewport: [u32; 2], clear: crate::Srgba, scene: &Scene, flats: &[crate::scene::FlatUse], nodes: &[NodeGpu], batches: &[Batch], mut b: usize, save: Option<usize>, backdrops_done: &[usize], device: &Arc<wgpu::Device>, queue: &Arc<wgpu::Queue>, stride: u64) -> (usize, Option<usize>) {
        let mut stop: Option<usize> = None;
        let mut flat_ranges = std::mem::take(&mut self.scratch_flat_ranges);
        {
            // 这一趟里绑着的主管线状态，与批次的辅助贴图。模糊与自定义绘制会换掉它们，画完要重新绑：
            // 一帧常有几十批（每张小图一批），每批都全部重绑的话光录制命令就占了渲染器的不少时间
            let begin = b;
            if let Some(p) = self.present.as_ref().filter(|_| wipe) {
                p.prepare_wipe(queue, regions, clear);
            }
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("main"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    ops: wgpu::Operations { load, store: wgpu::StoreOp::Store },
                    depth_slice: None,
                })],
                ..Default::default()
            });
            flat_ranges.clear();
            for (slot, region) in regions.iter().enumerate() {
                b = begin;
                let mut main_bound = false;
                let mut flat_bound = None;
                let mut bound_aux: Option<AuxTexture> = None;
                let damage = region.rect;
                let [sx, sy, sw, sh] = damage.unwrap_or([0, 0, viewport[0], viewport[1]]);
                if damage.is_some() {
                    pass.set_scissor_rect(sx, sy, sw, sh);
                }
                if let Some(p) = self.present.as_ref().filter(|_| wipe) {
                    p.wipe(&mut pass, slot as u32);
                    if region.solid.is_some() {
                        b = batches.len();
                        continue;
                    }
                }
                while b < batches.len() {
                    if save == Some(b) {
                        break;
                    }
                    match &batches[b] {
                        Batch::Instances { aux, range } => {
                            let range = damage.map_or(range.clone(), |d| damage::touching(scene, range.clone(), nodes, d));
                            if range.is_empty() {
                                b += 1;
                                continue;
                            }
                            let group = match aux {
                                AuxTexture::None => &self.dummy_group,
                                AuxTexture::Image(id) => match self.images.get(id) {
                                    Some(t) => &t.group,
                                    None => {
                                        b += 1;
                                        continue;
                                    }
                                },
                                AuxTexture::PathAtlas => match self.paths.group() {
                                    Some(g) => g,
                                    None => {
                                        b += 1;
                                        continue;
                                    }
                                },
                            };
                            let Some(buf) = self.instances.as_ref() else {
                                b += 1;
                                continue;
                            };
                            if !main_bound {
                                pass.set_pipeline(&self.pipeline);
                                pass.set_bind_group(0, &self.globals_group, &[]);
                                pass.set_bind_group(1, &self.atlas_group, &[]);
                                main_bound = true;
                                flat_bound = None;
                            }
                            if bound_aux != Some(*aux) {
                                pass.set_bind_group(2, group, &[]);
                                bound_aux = Some(*aux);
                            }
                            let span = self.timer.as_mut().and_then(|t| t.pass_begin(&mut pass, "instances"));
                            pass.set_vertex_buffer(0, buf.slice(u64::from(range.start) * stride..u64::from(range.end) * stride));
                            pass.draw(0..4, 0..range.len() as u32);
                            if let Some(t) = &mut self.timer {
                                t.pass_end(&mut pass, span);
                            }
                        }
                        Batch::Flat { index } => {
                            let f = &flats[*index];
                            if let Some(d) = damage {
                                self.painted.touching_flat_ranges(*index, f, nodes, d, &mut flat_ranges);
                            } else {
                                flat_ranges.clear();
                                if !f.range.is_empty() {
                                    flat_ranges.push(f.range.clone());
                                }
                            }
                            let group = match f.aux {
                                AuxTexture::None => Some(&self.dummy_group),
                                AuxTexture::Image(id) => self.images.get(&id).map(|t| &t.group),
                                AuxTexture::PathAtlas => self.paths.group(),
                            };
                            let id = f.layer.borrow().id;
                            let bound = self.flats.bound(id);
                            if let (false, Some(group), Some((buf, tables))) = (flat_ranges.is_empty(), group, bound) {
                                if flat_bound.is_none() {
                                    pass.set_pipeline(self.flats.pipeline());
                                    pass.set_bind_group(0, &self.globals_group, &[]);
                                    pass.set_bind_group(1, &self.atlas_group, &[]);
                                }
                                if flat_bound.map(|(_, aux)| aux) != Some(f.aux) {
                                    pass.set_bind_group(2, group, &[]);
                                }
                                if flat_bound.map(|(layer, _)| layer) != Some(id) {
                                    pass.set_bind_group(3, tables, &[]);
                                }
                                flat_bound = Some((id, f.aux));
                                (main_bound, bound_aux) = (false, None);
                                // 按绑定分组。含路径的层所有批次都绑定图集，flat.path 也包含同层的文字、底色等。
                                let span = self.timer.as_mut().and_then(|t| t.pass_begin(&mut pass, match f.aux {
                                    AuxTexture::None => "flat",
                                    AuxTexture::Image(_) => "flat.image",
                                    AuxTexture::PathAtlas => "flat.path",
                                }));
                                let stride = size_of::<crate::flat::FlatInst>() as u64;
                                for range in &flat_ranges {
                                    pass.set_vertex_buffer(0, buf.slice(u64::from(range.start) * stride..u64::from(range.end) * stride));
                                    pass.draw(0..4, 0..range.len() as u32);
                                }
                                if let Some(t) = &mut self.timer {
                                    t.pass_end(&mut pass, span);
                                }
                            }
                        }
                        Batch::Blurred { range } if damage.is_some_and(|d| !damage::touches_blurred(scene, range.clone(), nodes, d)) => {}
                        Batch::Blurred { range } => {
                            let span = self.timer.as_mut().and_then(|t| t.pass_begin(&mut pass, "blur.draw"));
                            self.blur.draw(&mut pass, &self.globals_group, range.clone());
                            if let Some(t) = &mut self.timer {
                                t.pass_end(&mut pass, span);
                            }
                            (main_bound, bound_aux, flat_bound) = (false, None, None);
                        }
                        Batch::Custom { index } => {
                            let item = &scene.customs[*index];
                            let info = self.info(item, nodes);
                            // 底下与自己都没变：这一帧不画
                            let seen = if item.draw.backdrop() { info.visible_rect() } else { info.pixel_rect(info.clip) };
                            if damage.is_some_and(|d| seen.and_then(|r| damage::overlap(r, d)).is_none()) {
                                b += 1;
                                continue;
                            }
                            if item.draw.backdrop() && self.copyable && !backdrops_done.contains(index) {
                                stop = Some(*index);
                                break;
                            }
                            let Some([x, y, w, h]) = info.pixel_rect(info.clip).and_then(|r| damage::overlap(r, [sx, sy, sw, sh])) else {
                                b += 1;
                                continue;
                            };
                            pass.set_scissor_rect(x, y, w, h);
                            let span = self.timer.as_mut().and_then(|t| t.pass_begin(&mut pass, item.draw.label()[2]));
                            item.draw.draw(&mut DrawContext { device, queue, pass: &mut pass, info });
                            if let Some(t) = &mut self.timer {
                                t.pass_end(&mut pass, span);
                            }
                            pass.set_scissor_rect(sx, sy, sw, sh);
                            (main_bound, bound_aux, flat_bound) = (false, None, None);
                        }
                    }
                    b += 1;
                }
            }
        }
        self.scratch_flat_ranges = flat_ranges;
        (b, stop)
    }

    /// 要背景的自定义绘制：拷出它底下已经画好的那块，交给它处理（这一项本身在下一趟画）
    #[allow(clippy::too_many_arguments)]
    fn draw_backdrop(&mut self, encoder: &mut wgpu::CommandEncoder, target_tex: &wgpu::Texture, device: &Arc<wgpu::Device>, queue: &Arc<wgpu::Queue>, scene: &Scene, nodes: &[NodeGpu], index: usize, frame_no: u64, scratch_format: wgpu::TextureFormat) {
        // 要背景的自定义绘制：拷出它底下已经画好的那块，交给它处理，再接着画（这一项本身在下一轮画）
        let item = &scene.customs[index];
        let info = self.info(item, nodes);
        if let Some(region) = info.visible_rect() {
            let span = self.timer.as_mut().and_then(|t| t.span_begin(&mut *encoder, item.draw.label()[1]));
            let [x, y, w, h] = region;
            let (tex, tv) = self.backdrop_texture(w, h);
            encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo { texture: target_tex, mip_level: 0, origin: wgpu::Origin3d { x, y, z: 0 }, aspect: wgpu::TextureAspect::All },
                tex.as_image_copy(),
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
            item.draw.filter_backdrop(&mut BackdropContext { device, queue, encoder: &mut *encoder, info, uniforms: &mut self.uniforms, texture: &tv, region, scratch_format, frame: frame_no, timer: self.timer.as_mut() });
            if let Some(t) = &mut self.timer {
                t.span_end(&mut *encoder, span);
            }
        }
    }
}
