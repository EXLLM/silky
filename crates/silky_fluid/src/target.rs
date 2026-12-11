//! 网格用的贴图

/// 流体的状态：半精度浮点，能渲染、能过滤（玻璃的着色器按双线性读水面）
pub(crate) const FIELD: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// 各格的拉普拉斯（见 surface.wgsl 的 fs_lap）：只在网格内部用、要精确，单精度
pub(crate) const LAP: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;
/// 哪里有水（见 surface.rs 开头的两层）：b 为底下那一层这一格属于第几池（池号 + 1，0 是墙），a 为所在那块玻璃的半宽（格）；
/// r、g 是上面那一层（叠在别的玻璃里的框）的同样两样，不在框里为 0
pub(crate) const MASK: wgpu::TextureFormat = wgpu::TextureFormat::Rgba32Float;

pub(crate) struct Target {
    pub(crate) view: wgpu::TextureView,
}

impl Target {
    fn new(device: &wgpu::Device, label: &str, [w, h]: [u32; 2], format: wgpu::TextureFormat) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            // 测试要读回来；水面跟着玻璃挪过以后从另一张拷回来（见 Surface::carry）
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        Self { view }
    }

    pub(crate) fn field(device: &wgpu::Device, label: &str, size: [u32; 2]) -> Self {
        Self::new(device, label, size, FIELD)
    }

    pub(crate) fn lap(device: &wgpu::Device, label: &str, size: [u32; 2]) -> Self {
        Self::new(device, label, size, LAP)
    }

    pub(crate) fn mask(device: &wgpu::Device, label: &str, size: [u32; 2]) -> Self {
        Self::new(device, label, size, MASK)
    }

    pub(crate) fn texture(&self) -> &wgpu::Texture {
        self.view.texture()
    }
}
