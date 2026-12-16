//! 表面：配置、取帧、呈现、离屏读回。

use super::*;

pub(super) enum AcquireOutcome {
    Frame(FrameImage),
    Retry,
    Parked,
}

impl Renderer {
    /// 按 config 重新配置交换链
    pub(super) fn configure(&self) {
        if let Some(s) = &self.surface {
            s.configure(&self.gpu.device, &self.config);
        }
    }

    /// 这一帧的交换链图像。取不到时（窗口被遮住、尺寸刚变）区分可重试与暂挂，需要的话重新配置
    pub(super) fn acquire(&mut self) -> AcquireOutcome {
        let Some(surface) = &self.surface else { return AcquireOutcome::Frame(FrameImage::Offscreen(self.offscreen_texture())) };
        match surface.get_current_texture() {
            // Suboptimal 仍能呈现。部分驱动会一直返回它，丢掉就永远画不出来；尺寸改变时 resize 会重配。
            wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => AcquireOutcome::Frame(FrameImage::Surface(f)),
            wgpu::CurrentSurfaceTexture::Timeout => AcquireOutcome::Retry,
            wgpu::CurrentSurfaceTexture::Lost | wgpu::CurrentSurfaceTexture::Outdated => {
                self.configure();
                AcquireOutcome::Retry
            }
            _ => AcquireOutcome::Parked,
        }
    }

    /// 呈现提前画好的那一帧（有的话）。命令已经提交过，这里只是告诉合成器换上它
    pub(crate) fn present_ahead(&mut self, pre_present: impl FnOnce()) {
        if let Some(frame) = self.ahead.take() {
            pre_present();
            self.present_image(frame);
        }
    }

    pub(super) fn present_image(&self, frame: FrameImage) {
        if let FrameImage::Surface(f) = frame {
            self.gpu.queue.present(f);
        }
    }

    /// 离屏的渲染器画到的图
    pub(super) fn offscreen_texture(&mut self) -> wgpu::Texture {
        let (w, h) = (self.config.width, self.config.height);
        if let Some(t) = self.offscreen.as_ref().filter(|t| t.width() == w && t.height() == h) {
            return t.clone();
        }
        let t = self.gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("offscreen"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.config.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        self.offscreen.insert(t).clone()
    }

    /// 读回离屏渲染的最后一帧：(宽, 高, 预乘的 BGRA)
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pub(crate) fn read_offscreen(&self) -> Option<(u32, u32, Vec<u8>)> {
        let t = self.offscreen.as_ref()?;
        let (w, h) = (t.width(), t.height());
        let row = (w * 4).next_multiple_of(256);
        let out = self.gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("offscreen_read"),
            size: u64::from(row) * u64::from(h),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            t.as_image_copy(),
            wgpu::TexelCopyBufferInfo { buffer: &out, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None } },
            t.size(),
        );
        self.gpu.queue.submit([encoder.finish()]);
        out.slice(..).map_async(wgpu::MapMode::Read, |r| r.expect("读回离屏的图"));
        self.gpu.device.poll(wgpu::PollType::wait_indefinitely()).ok()?;
        let bytes = out.slice(..).get_mapped_range().ok()?;
        let mut data = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            let at = (y * row) as usize;
            data.extend_from_slice(&bytes[at..at + (w * 4) as usize]);
        }
        Some((w, h, data))
    }

    pub(crate) fn has_ahead(&self) -> bool {
        self.ahead.is_some()
    }
}
