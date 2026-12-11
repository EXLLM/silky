//! 每帧：天空、雾、阴影、树、合成，尺寸变化。

use crate::sky::HDR;

use super::*;

impl Forest {
    /// 森林各遍读的天空：参数、采样器、透射率表、天空视图、噪声、探针、云的三维噪声
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn sky_group(
        &self,
        uniform: &wgpu::Buffer,
        clamped: &wgpu::Sampler,
        wrapped: &wgpu::Sampler,
        transmittance: &wgpu::TextureView,
        skyview: &wgpu::TextureView,
        noise: &wgpu::TextureView,
        probe: &wgpu::TextureView,
        volume: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        let tv = wgpu::BindingResource::TextureView;
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("forest_sky"),
            layout: &self.layouts.sky,
            entries: &[
                entry(0, uniform.as_entire_binding()),
                entry(1, wgpu::BindingResource::Sampler(clamped)),
                entry(2, wgpu::BindingResource::Sampler(wrapped)),
                entry(3, tv(transmittance)),
                entry(5, tv(skyview)),
                entry(6, tv(noise)),
                entry(11, tv(probe)),
                entry(12, tv(volume)),
            ],
        })
    }

    /// 太阳露出多少（1×1，a 给人物用，见 forest_post.wgsl 的 fs_sun）
    pub(crate) fn sun_view(&self) -> &wgpu::TextureView {
        &self.sun_target[self.sun_flip]
    }

    pub(super) fn resize(&mut self, (w, h): (u32, u32)) -> Option<Targets> {
        if self.targets.as_ref().is_some_and(|t| t.size == (w, h)) {
            return None;
        }
        let device = &self.device;
        let lit = hdr_target(device, "forest_lit", w, h, HDR);
        let depth = hdr_target(device, "forest_depth", w, h, DEPTH);
        let history = [
            hdr_target(device, "forest_history_a", w, h, HDR),
            hdr_target(device, "forest_history_b", w, h, HDR),
        ];
        let (fw, fh) = (w.div_ceil(2), h.div_ceil(2));
        let fog = [
            hdr_target(device, "forest_fog_a", fw, fh, HDR),
            hdr_target(device, "forest_fog_b", fw, fh, HDR),
        ];
        let fog_dist = hdr_target(device, "forest_fog_dist", fw, fh, FOG_DIST);
        let tv = wgpu::BindingResource::TextureView;
        let sun_groups = std::array::from_fn(|i| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("forest_sun"),
                layout: &self.layouts.sun,
                entries: &[
                    entry(1, self.uniform.as_entire_binding()),
                    entry(9, tv(&depth)),
                    entry(10, tv(&self.sun_target[1 - i])),
                ],
            })
        });
        let fog_groups = std::array::from_fn(|i| self.fog_group(&depth, &fog[1 - i]));
        let resolve_groups = std::array::from_fn(|i| {
            self.resolve_group(&depth, &fog[i], &lit, &history[1 - i], &fog_dist, i)
        });
        let actor_groups = std::array::from_fn(|i| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("forest_actor"),
                layout: &self.layouts.actor,
                entries: &[
                    entry(1, self.uniform.as_entire_binding()),
                    entry(6, tv(&self.shadow_view)),
                    entry(7, wgpu::BindingResource::Sampler(&self.compare)),
                    entry(12, tv(&history[i])),
                    entry(13, tv(&self.sun_target[i])),
                ],
            })
        });
        self.targets.replace(Targets {
            size: (w, h),
            lit,
            depth,
            history,
            sun_groups,
            fog_groups,
            fog,
            fog_dist,
            resolve_groups,
            actor_groups,
        })
    }

    pub(super) fn fog_group(
        &self,
        depth: &wgpu::TextureView,
        prev_fog: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        let tv = wgpu::BindingResource::TextureView;
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("forest_fog"),
            layout: &self.layouts.fog,
            entries: &[
                entry(1, self.uniform.as_entire_binding()),
                entry(6, tv(&self.shadow_view)),
                entry(7, wgpu::BindingResource::Sampler(&self.compare)),
                entry(9, tv(depth)),
                entry(10, tv(prev_fog)),
                entry(14, tv(&self.vis_view)),
            ],
        })
    }

    pub(super) fn resolve_group(
        &self,
        depth: &wgpu::TextureView,
        fog: &wgpu::TextureView,
        lit: &wgpu::TextureView,
        prev_color: &wgpu::TextureView,
        fog_dist: &wgpu::TextureView,
        now: usize,
    ) -> wgpu::BindGroup {
        let tv = wgpu::BindingResource::TextureView;
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("forest_resolve"),
            layout: &self.layouts.resolve,
            entries: &[
                entry(1, self.uniform.as_entire_binding()),
                entry(9, tv(depth)),
                entry(10, tv(fog)),
                entry(11, tv(lit)),
                entry(12, tv(prev_color)),
                entry(13, tv(&self.sun_target[now])),
                entry(15, tv(fog_dist)),
            ],
        })
    }

    /// 一级影子图：把相机视锥里 [near, far] 这一段（高度限在树能挡到的范围里）从太阳方向框住
    pub(super) fn fit(&self, frame: &Frame, near: f32, far: f32) -> (Mat, f32, f32) {
        let lf = normalize([-frame.light[0], -frame.light[1], -frame.light[2]]);
        let side = if lf[1].abs() > 0.99 {
            [1.0, 0.0, 0.0]
        } else {
            [0.0, 1.0, 0.0]
        };
        let lr = normalize(cross(side, lf));
        let lu = cross(lf, lr);
        let home = eye_at(0.0);
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for dist in [near, far] {
            for sx in [-1.0, 1.0] {
                for sy in [-1.0, 1.0] {
                    let d: [f32; 3] = std::array::from_fn(|i| {
                        frame.forward[i]
                            + frame.right[i] * frame.tan_h * sx
                            + frame.up[i] * (frame.tan_v * sy + frame.shift)
                    });
                    let mut p: [f32; 3] = std::array::from_fn(|i| home[i] + d[i] * dist);
                    // 地面往前低下去（woods::fall），右边的山坡往下走（离路越远越低）：远处的树根在零下十几米
                    p[1] = p[1].clamp(-4.0 + crate::woods::fall(dist) - 0.25 * dist, TREETOP + 2.0);
                    let q = [dot(p, lr), dot(p, lu), dot(p, lf)];
                    for i in 0..3 {
                        lo[i] = lo[i].min(q[i]);
                        hi[i] = hi[i].max(q[i]);
                    }
                }
            }
        }
        let pad = DRIFT + 3.0;
        let (a0, a1) = (lo[0] - pad, hi[0] + pad);
        let (b0, b1) = (lo[1] - pad, hi[1] + pad);
        // 朝太阳那边多留：远处高高的树梢也要投进来
        let (c0, c1) = (lo[2] - 180.0, hi[2] + 10.0);
        let (ha, hb, dc) = ((a1 - a0) * 0.5, (b1 - b0) * 0.5, c1 - c0);
        let (ca, cb) = ((a0 + a1) * 0.5, (b0 + b1) * 0.5);
        let m = [
            [lr[0] / ha, lu[0] / hb, lf[0] / dc, 0.0],
            [lr[1] / ha, lu[1] / hb, lf[1] / dc, 0.0],
            [lr[2] / ha, lu[2] / hb, lf[2] / dc, 0.0],
            [-ca / ha, -cb / hb, -c0 / dc, 1.0],
        ];
        (m, (ha.max(hb) * 2.0) / self.shadow_size as f32, dc)
    }

    pub(super) fn draw_trees(&self, pass: &mut wgpu::RenderPass<'_>, camera: bool) {
        pass.set_vertex_buffer(0, self.tree_vertices.slice(..));
        pass.set_vertex_buffer(1, self.instances.slice(..));
        pass.set_index_buffer(self.tree_indices.slice(..), wgpu::IndexFormat::Uint32);
        for d in &self.draws {
            let instances = if camera {
                d.camera.clone()
            } else {
                d.instances.clone()
            };
            if !instances.is_empty() {
                pass.draw_indexed(d.indices.clone(), d.base_vertex, instances);
            }
        }
    }

    pub(super) fn render_shadows(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &Frame,
        sky_group: &wgpu::BindGroup,
    ) {
        let mut near = NEAR;
        for (i, &far) in CASCADES.iter().enumerate() {
            let (m, texel, span) = self.fit(frame, near, far);
            self.shadow[i] = m;
            self.texel[i] = texel;
            self.span[i] = span;
            self.queue
                .write_buffer(&self.cascade_views[i], 0, bytemuck::bytes_of(&m));
            near = far;
        }
        for i in 0..3 {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("forest_shadow"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.shadow_layers[i],
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipes.shadow_tree);
            pass.set_bind_group(0, sky_group, &[]);
            pass.set_bind_group(1, &self.shadow_groups[i], &[]);
            self.draw_trees(&mut pass, false);
        }
        // 雾的受光体积：一遍写四层。读的参数（逆矩阵、体积边长）在这一帧的 uniform 里，提交之前就写好了
        for p in 0..VIS_LAYERS * 3 / VIS_PER_PASS {
            let attachments: Vec<Option<wgpu::RenderPassColorAttachment>> = (0..VIS_PER_PASS)
                .map(|k| {
                    Some(wgpu::RenderPassColorAttachment {
                        view: &self.vis_layers[(p * VIS_PER_PASS + k) as usize],
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })
                })
                .collect();
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("forest_bake"),
                color_attachments: &attachments,
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipes.bake);
            pass.set_bind_group(0, sky_group, &[]);
            pass.set_bind_group(1, &self.bake_group, &[]);
            pass.draw(0..3, p..p + 1);
        }
    }

    /// 画一帧，结果（显示颜色）写进 output；人物用的身后环境（线性辐亮度）、人物那个平面上的阳光写进 actor 的两张（窗口的 1/8）
    pub(crate) fn render(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &Frame,
        sky_group: &wgpu::BindGroup,
        output: &wgpu::TextureView,
        actor: [&wgpu::TextureView; 2],
    ) {
        if self
            .pipes
            .refresh(&self.device, || pipes(&self.device, &self.layouts))
        {
            self.shadow_key = None;
            self.frames = 0;
        }
        let old_targets = self.resize(frame.size);
        let (w, h) = frame.size;
        let t = frame.time;
        let key = [
            frame.light[0],
            frame.light[1],
            frame.light[2],
            frame.tan_h,
            frame.tan_v,
            frame.shift,
        ]
        .map(|v| (v * 4096.0).round().to_bits());
        if self.shadow_key != Some(key) {
            self.shadow_key = Some(key);
            self.frames = 0;
            self.render_shadows(encoder, frame, sky_group);
        }
        // time 是场景秒。8 倍速掉一两帧时它会跨过 0.5 秒，相机仍在连续运动，可以重投影。
        let jump =
            t < self.last_time || t - self.last_time > MAX_PLAYBACK_GAP * frame.speed.max(1.0);
        if jump {
            self.frames = 0;
        }
        self.last_time = t;
        let valid = self.frames > 0 && self.prev_view_proj.is_some();
        let n = self.frames % 16 + 1;
        let jitter = [
            (halton(n, 2) - 0.5) * 2.0 / w as f32,
            (halton(n, 3) - 0.5) * 2.0 / h as f32,
        ];
        let eye = eye_at(t);
        let view = view_matrix(frame.right, frame.up, frame.forward, eye);
        let view_proj = mul(
            &projection(frame.tan_h, frame.tan_v, frame.shift, jitter),
            &view,
        );
        let steady = mul(
            &projection(frame.tan_h, frame.tan_v, frame.shift, [0.0; 2]),
            &view,
        );
        let prev = if valid {
            self.prev_view_proj.unwrap_or(steady)
        } else {
            steady
        };
        let uniform = Uniform {
            view_proj,
            inv_view_proj: inverse(&view_proj),
            prev_view_proj: prev,
            shadow: self.shadow,
            camera: [eye[0], eye[1], eye[2], t],
            jitter: [
                jitter[0],
                jitter[1],
                if valid { 1.0 } else { 0.0 },
                self.frames as f32,
            ],
            size: [
                w as f32,
                h as f32,
                w.div_ceil(2) as f32,
                h.div_ceil(2) as f32,
            ],
            fog: [0.014, 34.0, 0.76, 0.05],
            cascade: [CASCADES[0], CASCADES[1], CASCADES[2], BEYOND],
            texel: [
                self.texel[0],
                self.texel[1],
                self.texel[2],
                self.shadow_size as f32,
            ],
            wind: [t * 0.42, t * 0.015, t * 0.13, 0.6],
            clip: [NEAR, FOG_FAR, TREETOP, 1.0],
            look: [3.4, 0.05, 0.045, 46.0],
            span: [
                self.span[0],
                self.span[1],
                self.span[2],
                self.vis_size as f32,
            ],
            rise: std::array::from_fn(|i| {
                let m = inverse(&self.shadow[i]);
                [m[0][1], m[1][1], m[2][1], m[3][1]]
            }),
        };
        self.queue
            .write_buffer(&self.uniform, 0, bytemuck::bytes_of(&uniform));
        self.queue
            .write_buffer(&self.camera, 0, bytemuck::bytes_of(&view_proj));
        let targets = self.targets.as_ref().expect("resize 建好了");
        let now = self.flip;
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("forest_depth"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &targets.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, sky_group, &[]);
            pass.set_bind_group(1, &self.geo_group, &[]);
            pass.set_pipeline(&self.pipes.tree_depth);
            self.draw_trees(&mut pass, true);
        }
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("forest_geo"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &targets.lit,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &targets.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, sky_group, &[]);
            pass.set_bind_group(1, &self.geo_group, &[]);
            // 先画树：树挡住的地面不用算
            pass.set_pipeline(&self.pipes.tree);
            self.draw_trees(&mut pass, true);
            pass.set_pipeline(&self.pipes.ground);
            pass.set_vertex_buffer(0, self.ground_vertices.slice(..));
            pass.set_index_buffer(self.ground_indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..self.ground_count, 0, 0..1);
        }
        let fullscreen = |encoder: &mut wgpu::CommandEncoder,
                          label: &str,
                          views: &[&wgpu::TextureView],
                          pipeline: &wgpu::RenderPipeline,
                          group: &wgpu::BindGroup| {
            let attachments: Vec<Option<wgpu::RenderPassColorAttachment>> = views
                .iter()
                .map(|v| {
                    Some(wgpu::RenderPassColorAttachment {
                        view: v,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })
                })
                .collect();
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(label),
                color_attachments: &attachments,
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, sky_group, &[]);
            pass.set_bind_group(1, group, &[]);
            pass.draw(0..3, 0..1);
        };
        fullscreen(
            encoder,
            "forest_sun",
            &[&self.sun_target[now]],
            &self.pipes.sun,
            &targets.sun_groups[now],
        );
        self.sun_flip = now;
        // 只换内部分辨率时仍可按屏幕 UV 重投影。换档后的第一帧借用旧纹理，随后继续双缓冲。
        let resized_groups = old_targets.as_ref().filter(|_| valid).map(|old| {
            let fog = self.fog_group(&targets.depth, &old.fog[1 - now]);
            let resolve = self.resolve_group(
                &targets.depth,
                &targets.fog[now],
                &targets.lit,
                &old.history[1 - now],
                &targets.fog_dist,
                now,
            );
            (fog, resolve)
        });
        let (fog_group, resolve_group) = resized_groups.as_ref().map_or(
            (&targets.fog_groups[now], &targets.resolve_groups[now]),
            |(fog, resolve)| (fog, resolve),
        );
        fullscreen(
            encoder,
            "forest_fog",
            &[&targets.fog[now], &targets.fog_dist],
            &self.pipes.fog,
            fog_group,
        );
        fullscreen(
            encoder,
            "forest_resolve",
            &[&targets.history[now], output],
            &self.pipes.resolve,
            resolve_group,
        );
        fullscreen(
            encoder,
            "forest_actor",
            &actor,
            &self.pipes.actor_light,
            &targets.actor_groups[now],
        );
        self.prev_view_proj = Some(steady);
        self.flip = 1 - now;
        self.frames = self.frames.saturating_add(1);
    }

    pub(crate) fn tree_count(&self) -> u32 {
        self.draws.iter().map(|d| d.instances.len() as u32).sum()
    }
}
