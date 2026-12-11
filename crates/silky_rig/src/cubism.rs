//! Live2D Cubism Core（官方的模型形变库）的接口：读 .moc3、按参数算出每个网格的顶点、不透明度、颜色与绘制顺序。
//! 声明照 SDK 的 Core/include/Live2DCubismCore.h（Core 06.00）手写，只声明用到的。
//!
//! Core 只管形变，画法（受光、材质、遮罩……）仍是本程序自己的（rig.rs 之后的一切）。
//! Core 是 Live2D 的专有软件，链接方式见 build.rs；没有链接时这里的函数一律报错。
//!
//! # 为什么不自己解析 .moc3、自己算形变
//!
//! - .moc3 没有公开的规范，只能照逆向或官方代码写，来源与版权说不清；
//! - 格式随 Core 新版不断加东西（混合模式、离屏绘制……），自己的实现跟不上，细节也对不上官方的结果，
//!   而模型是作者按 Core 的结果调的；
//! - 用户给的畸形文件要靠 Core 的 csmHasMocConsistency 检查，自己写的读取器每处偏移、长度都得自己防；
//! - 许可省不掉：让用户导入任意 Live2D 模型要 Live2D 批准（见 allow.rs），与读模型的代码是谁写的无关。
//!
//! 值得自己做的是 Core 之后的画法、受光，以及格式公开的动作、物理、表情。
//!
//! 升级 Core 时要重新核对的约定（头文件里没写清）：
//! - 顶点是模型单位、y 向上，贴图坐标的 v 也向上；三角形的绕向因此与画布坐标里相反（换算见 rig.rs）；
//! - csmGetDrawableBlendModes：低 8 位是颜色混合，再 8 位是 alpha 混合（照 SDK Framework 的 csmBlendMode.cpp）；
//! - csmGetRenderOrders 的长度是网格数加离屏数，前面是网格（照 Framework 各渲染器的 DrawObjectLoop）。
//!
//! This application contains Live2D Cubism SDK, which is licensed by Live2D Inc.

#![allow(non_camel_case_types, non_snake_case)]

use std::alloc::Layout;
use std::sync::Arc;

/// Core 要求的对齐：moc 64 字节、模型 16 字节
const ALIGN_MOC: usize = 64;
const ALIGN_MODEL: usize = 16;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct csmVector2 {
    pub(crate) X: f32,
    pub(crate) Y: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct csmVector4 {
    pub(crate) X: f32,
    pub(crate) Y: f32,
    pub(crate) Z: f32,
    pub(crate) W: f32,
}

#[repr(C)]
struct csmMoc {
    _opaque: [u8; 0],
}

#[repr(C)]
struct csmModel {
    _opaque: [u8; 0],
}

/// 常量标志（csmGetDrawableConstantFlags）
pub(crate) const BLEND_ADDITIVE: u8 = 1 << 0;
pub(crate) const BLEND_MULTIPLICATIVE: u8 = 1 << 1;
pub(crate) const DOUBLE_SIDED: u8 = 1 << 2;
pub(crate) const INVERTED_MASK: u8 = 1 << 3;
/// 动态标志（csmGetDrawableDynamicFlags）
pub(crate) const VISIBLE: u8 = 1 << 0;

/// 混合模式（csmGetDrawableBlendModes）：低 8 位是颜色混合，再 8 位是 alpha 混合
pub(crate) const COLOR_BLEND_ADD_COMPATIBLE: i32 = 1;
pub(crate) const COLOR_BLEND_MULTIPLY_COMPATIBLE: i32 = 2;

#[cfg(cubism_core)]
unsafe extern "C" {
    fn csmGetLatestMocVersion() -> u32;
    fn csmGetMocVersion(address: *const u8, size: u32) -> u32;
    fn csmHasMocConsistency(address: *mut u8, size: u32) -> i32;
    fn csmReviveMocInPlace(address: *mut u8, size: u32) -> *mut csmMoc;
    fn csmGetSizeofModel(moc: *const csmMoc) -> u32;
    fn csmInitializeModelInPlace(moc: *const csmMoc, address: *mut u8, size: u32) -> *mut csmModel;
    fn csmUpdateModel(model: *mut csmModel);
    fn csmGetRenderOrders(model: *const csmModel) -> *const i32;
    fn csmReadCanvasInfo(model: *const csmModel, size: *mut csmVector2, origin: *mut csmVector2, ppu: *mut f32);

    fn csmGetParameterCount(model: *const csmModel) -> i32;
    fn csmGetParameterIds(model: *const csmModel) -> *const *const std::ffi::c_char;
    fn csmGetParameterMinimumValues(model: *const csmModel) -> *const f32;
    fn csmGetParameterMaximumValues(model: *const csmModel) -> *const f32;
    fn csmGetParameterDefaultValues(model: *const csmModel) -> *const f32;
    fn csmGetParameterValues(model: *mut csmModel) -> *mut f32;

    fn csmGetPartCount(model: *const csmModel) -> i32;
    fn csmGetPartIds(model: *const csmModel) -> *const *const std::ffi::c_char;
    fn csmGetPartOpacities(model: *mut csmModel) -> *mut f32;
    fn csmGetPartParentPartIndices(model: *const csmModel) -> *const i32;

    fn csmGetDrawableCount(model: *const csmModel) -> i32;
    fn csmGetDrawableIds(model: *const csmModel) -> *const *const std::ffi::c_char;
    fn csmGetDrawableConstantFlags(model: *const csmModel) -> *const u8;
    fn csmGetDrawableDynamicFlags(model: *const csmModel) -> *const u8;
    fn csmGetDrawableBlendModes(model: *const csmModel) -> *const i32;
    fn csmGetDrawableTextureIndices(model: *const csmModel) -> *const i32;
    fn csmGetDrawableOpacities(model: *const csmModel) -> *const f32;
    fn csmGetDrawableMaskCounts(model: *const csmModel) -> *const i32;
    fn csmGetDrawableMasks(model: *const csmModel) -> *const *const i32;
    fn csmGetDrawableVertexCounts(model: *const csmModel) -> *const i32;
    fn csmGetDrawableVertexPositions(model: *const csmModel) -> *const *const csmVector2;
    fn csmGetDrawableVertexUvs(model: *const csmModel) -> *const *const csmVector2;
    fn csmGetDrawableIndexCounts(model: *const csmModel) -> *const i32;
    fn csmGetDrawableIndices(model: *const csmModel) -> *const *const u16;
    fn csmGetDrawableMultiplyColors(model: *const csmModel) -> *const csmVector4;
    fn csmGetDrawableScreenColors(model: *const csmModel) -> *const csmVector4;
    fn csmGetDrawableParentPartIndices(model: *const csmModel) -> *const i32;

    fn csmGetOffscreenCount(model: *const csmModel) -> i32;
}

/// 没有链接 Core 时的替身：读模型时报错，别的都到不了
#[cfg(not(cubism_core))]
mod absent {
    use super::*;

    pub(super) const MISSING: &str = "这个版本没有带 Live2D Cubism Core，读不了 Live2D 模型";

    macro_rules! absent {
        ($($name:ident($($arg:ident: $ty:ty),*) -> $ret:ty;)*) => {
            $(#[allow(unused_variables)] pub(super) unsafe fn $name($($arg: $ty),*) -> $ret { unreachable!("{}", MISSING) })*
        };
    }

    absent! {
        csmGetLatestMocVersion() -> u32;
        csmGetMocVersion(a: *const u8, s: u32) -> u32;
        csmHasMocConsistency(a: *mut u8, s: u32) -> i32;
        csmReviveMocInPlace(a: *mut u8, s: u32) -> *mut csmMoc;
        csmGetSizeofModel(m: *const csmMoc) -> u32;
        csmInitializeModelInPlace(m: *const csmMoc, a: *mut u8, s: u32) -> *mut csmModel;
        csmUpdateModel(m: *mut csmModel) -> ();
        csmGetRenderOrders(m: *const csmModel) -> *const i32;
        csmReadCanvasInfo(m: *const csmModel, a: *mut csmVector2, b: *mut csmVector2, c: *mut f32) -> ();
        csmGetParameterCount(m: *const csmModel) -> i32;
        csmGetParameterIds(m: *const csmModel) -> *const *const std::ffi::c_char;
        csmGetParameterMinimumValues(m: *const csmModel) -> *const f32;
        csmGetParameterMaximumValues(m: *const csmModel) -> *const f32;
        csmGetParameterDefaultValues(m: *const csmModel) -> *const f32;
        csmGetParameterValues(m: *mut csmModel) -> *mut f32;
        csmGetPartCount(m: *const csmModel) -> i32;
        csmGetPartIds(m: *const csmModel) -> *const *const std::ffi::c_char;
        csmGetPartOpacities(m: *mut csmModel) -> *mut f32;
        csmGetPartParentPartIndices(m: *const csmModel) -> *const i32;
        csmGetDrawableCount(m: *const csmModel) -> i32;
        csmGetDrawableIds(m: *const csmModel) -> *const *const std::ffi::c_char;
        csmGetDrawableConstantFlags(m: *const csmModel) -> *const u8;
        csmGetDrawableDynamicFlags(m: *const csmModel) -> *const u8;
        csmGetDrawableBlendModes(m: *const csmModel) -> *const i32;
        csmGetDrawableTextureIndices(m: *const csmModel) -> *const i32;
        csmGetDrawableOpacities(m: *const csmModel) -> *const f32;
        csmGetDrawableMaskCounts(m: *const csmModel) -> *const i32;
        csmGetDrawableMasks(m: *const csmModel) -> *const *const i32;
        csmGetDrawableVertexCounts(m: *const csmModel) -> *const i32;
        csmGetDrawableVertexPositions(m: *const csmModel) -> *const *const csmVector2;
        csmGetDrawableVertexUvs(m: *const csmModel) -> *const *const csmVector2;
        csmGetDrawableIndexCounts(m: *const csmModel) -> *const i32;
        csmGetDrawableIndices(m: *const csmModel) -> *const *const u16;
        csmGetDrawableMultiplyColors(m: *const csmModel) -> *const csmVector4;
        csmGetDrawableScreenColors(m: *const csmModel) -> *const csmVector4;
        csmGetDrawableParentPartIndices(m: *const csmModel) -> *const i32;
        csmGetOffscreenCount(m: *const csmModel) -> i32;
    }
}
#[cfg(not(cubism_core))]
use absent::*;

/// 按对齐要求分配的一块内存（Core 就地写在里面）
struct Block {
    ptr: *mut u8,
    layout: Layout,
}

impl Block {
    fn new(size: usize, align: usize) -> Result<Self, String> {
        let layout = Layout::from_size_align(size.max(1), align).map_err(|e| e.to_string())?;
        // SAFETY: 大小非零
        let ptr = unsafe { std::alloc::alloc_zeroed(layout) };
        if ptr.is_null() {
            return Err("内存不够".into());
        }
        Ok(Self { ptr, layout })
    }
}

impl Drop for Block {
    fn drop(&mut self) {
        // SAFETY: 按同一个 layout 分配的
        unsafe { std::alloc::dealloc(self.ptr, self.layout) }
    }
}

/// 读进来的 .moc3：只读，几个实例共用
pub(crate) struct Moc {
    moc: *const csmMoc,
    model_size: u32,
    _block: Block,
}

// SAFETY: 复活之后的 moc 只读，Core 允许多个模型同时引用它
unsafe impl Send for Moc {}
unsafe impl Sync for Moc {}

impl Moc {
    #[cfg_attr(not(cubism_core), allow(unreachable_code, unused_variables))]
    pub(crate) fn new(bytes: &[u8]) -> Result<Arc<Self>, String> {
        #[cfg(not(cubism_core))]
        return Err(MISSING.into());
        let size = u32::try_from(bytes.len()).map_err(|_| "模型文件太大")?;
        let block = Block::new(bytes.len(), ALIGN_MOC)?;
        // SAFETY: block 至少有 bytes.len() 字节、按 64 字节对齐；下面的 Core 函数都只碰这一块
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), block.ptr, bytes.len());
            let version = csmGetMocVersion(block.ptr, size);
            if version == 0 {
                return Err("不是 .moc3 模型文件".into());
            }
            if version > csmGetLatestMocVersion() {
                return Err("模型文件的版本太新，这个版本的 Live2D Cubism Core 读不了".into());
            }
            if csmHasMocConsistency(block.ptr, size) != 1 {
                return Err("模型文件损坏".into());
            }
            let moc = csmReviveMocInPlace(block.ptr, size);
            if moc.is_null() {
                return Err("模型文件损坏".into());
            }
            let model_size = csmGetSizeofModel(moc);
            if model_size == 0 {
                return Err("模型文件损坏".into());
            }
            Ok(Arc::new(Self { moc, model_size, _block: block }))
        }
    }
}

/// 一个模型实例：参数、部件不透明度可写，每次 update 之后读出各网格的状态
pub(crate) struct Instance {
    model: *mut csmModel,
    _block: Block,
    _moc: Arc<Moc>,
}

// SAFETY: 实例的内存归它独占；读写都经过 &self / &mut self
unsafe impl Send for Instance {}
unsafe impl Sync for Instance {}

/// 指针为空（Core 出错）时当作空
///
/// SAFETY: ptr 非空时指向至少 n 个 T
unsafe fn slice<'a, T>(ptr: *const T, n: usize) -> &'a [T] {
    if ptr.is_null() || n == 0 { &[] } else { unsafe { std::slice::from_raw_parts(ptr, n) } }
}

/// SAFETY: 同 slice
unsafe fn slice_mut<'a, T>(ptr: *mut T, n: usize) -> &'a mut [T] {
    if ptr.is_null() || n == 0 { &mut [] } else { unsafe { std::slice::from_raw_parts_mut(ptr, n) } }
}

fn count(n: i32) -> usize {
    usize::try_from(n).unwrap_or(0)
}

/// SAFETY: names 指向 n 个以 0 结尾的字符串
unsafe fn names(names: *const *const std::ffi::c_char, n: usize) -> Vec<String> {
    unsafe { slice(names, n) }.iter().map(|&s| if s.is_null() { String::new() } else { unsafe { std::ffi::CStr::from_ptr(s) }.to_string_lossy().into_owned() }).collect()
}

// 下面的 SAFETY：model 是 csmInitializeModelInPlace 建好的，Core 返回的数组长度就是对应的个数
impl Instance {
    pub(crate) fn new(moc: &Arc<Moc>) -> Result<Self, String> {
        let block = Block::new(moc.model_size as usize, ALIGN_MODEL)?;
        // SAFETY: block 的大小是 csmGetSizeofModel 给的，按 16 字节对齐；moc 由 _moc 保活
        let model = unsafe { csmInitializeModelInPlace(moc.moc, block.ptr, moc.model_size) };
        if model.is_null() {
            return Err("模型文件损坏".into());
        }
        Ok(Self { model, _block: block, _moc: moc.clone() })
    }

    pub(crate) fn update(&mut self) {
        unsafe { csmUpdateModel(self.model) }
    }

    /// (画布大小（像素）, 原点在画布上的位置（像素）, 每单位多少像素)
    pub(crate) fn canvas(&self) -> (csmVector2, csmVector2, f32) {
        let (mut size, mut origin, mut ppu) = (csmVector2::default(), csmVector2::default(), 0.0);
        unsafe { csmReadCanvasInfo(self.model, &mut size, &mut origin, &mut ppu) };
        (size, origin, ppu)
    }

    pub(crate) fn offscreen_count(&self) -> usize {
        count(unsafe { csmGetOffscreenCount(self.model) })
    }

    pub(crate) fn param_count(&self) -> usize {
        count(unsafe { csmGetParameterCount(self.model) })
    }

    pub(crate) fn param_ids(&self) -> Vec<String> {
        unsafe { names(csmGetParameterIds(self.model), self.param_count()) }
    }

    /// (最小, 最大, 默认)
    pub(crate) fn param_ranges(&self) -> (&[f32], &[f32], &[f32]) {
        let n = self.param_count();
        unsafe { (slice(csmGetParameterMinimumValues(self.model), n), slice(csmGetParameterMaximumValues(self.model), n), slice(csmGetParameterDefaultValues(self.model), n)) }
    }

    pub(crate) fn param_values(&mut self) -> &mut [f32] {
        let n = self.param_count();
        unsafe { slice_mut(csmGetParameterValues(self.model), n) }
    }

    pub(crate) fn part_count(&self) -> usize {
        count(unsafe { csmGetPartCount(self.model) })
    }

    pub(crate) fn part_ids(&self) -> Vec<String> {
        unsafe { names(csmGetPartIds(self.model), self.part_count()) }
    }

    pub(crate) fn part_parents(&self) -> &[i32] {
        unsafe { slice(csmGetPartParentPartIndices(self.model), self.part_count()) }
    }

    pub(crate) fn part_opacities(&mut self) -> &mut [f32] {
        let n = self.part_count();
        unsafe { slice_mut(csmGetPartOpacities(self.model), n) }
    }

    pub(crate) fn drawable_count(&self) -> usize {
        count(unsafe { csmGetDrawableCount(self.model) })
    }

    pub(crate) fn drawable_ids(&self) -> Vec<String> {
        unsafe { names(csmGetDrawableIds(self.model), self.drawable_count()) }
    }

    pub(crate) fn constant_flags(&self) -> &[u8] {
        unsafe { slice(csmGetDrawableConstantFlags(self.model), self.drawable_count()) }
    }

    pub(crate) fn dynamic_flags(&self) -> &[u8] {
        unsafe { slice(csmGetDrawableDynamicFlags(self.model), self.drawable_count()) }
    }

    pub(crate) fn blend_modes(&self) -> &[i32] {
        unsafe { slice(csmGetDrawableBlendModes(self.model), self.drawable_count()) }
    }

    pub(crate) fn texture_indices(&self) -> &[i32] {
        unsafe { slice(csmGetDrawableTextureIndices(self.model), self.drawable_count()) }
    }

    pub(crate) fn drawable_parts(&self) -> &[i32] {
        unsafe { slice(csmGetDrawableParentPartIndices(self.model), self.drawable_count()) }
    }

    pub(crate) fn opacities(&self) -> &[f32] {
        unsafe { slice(csmGetDrawableOpacities(self.model), self.drawable_count()) }
    }

    /// 网格与离屏一起排的绘制顺序：第 i 项是第 i 个网格（之后是离屏）排在第几
    pub(crate) fn render_orders(&self) -> &[i32] {
        unsafe { slice(csmGetRenderOrders(self.model), self.drawable_count() + self.offscreen_count()) }
    }

    pub(crate) fn multiply_colors(&self) -> &[csmVector4] {
        unsafe { slice(csmGetDrawableMultiplyColors(self.model), self.drawable_count()) }
    }

    pub(crate) fn screen_colors(&self) -> &[csmVector4] {
        unsafe { slice(csmGetDrawableScreenColors(self.model), self.drawable_count()) }
    }

    /// 第 i 个网格用作遮罩的网格
    pub(crate) fn masks(&self, i: usize) -> &[i32] {
        let n = self.drawable_count();
        unsafe {
            let counts = slice(csmGetDrawableMaskCounts(self.model), n);
            let lists = slice(csmGetDrawableMasks(self.model), n);
            match (counts.get(i), lists.get(i)) {
                (Some(&c), Some(&p)) => slice(p, count(c)),
                _ => &[],
            }
        }
    }

    fn vertex_count(&self, i: usize) -> usize {
        unsafe { slice(csmGetDrawableVertexCounts(self.model), self.drawable_count()) }.get(i).map_or(0, |&c| count(c))
    }

    /// 第 i 个网格此刻的顶点（模型单位，y 向上）
    pub(crate) fn positions(&self, i: usize) -> &[csmVector2] {
        let n = self.vertex_count(i);
        unsafe { slice(csmGetDrawableVertexPositions(self.model), self.drawable_count()).get(i).map_or(&[], |&p| slice(p, n)) }
    }

    pub(crate) fn uvs(&self, i: usize) -> &[csmVector2] {
        let n = self.vertex_count(i);
        unsafe { slice(csmGetDrawableVertexUvs(self.model), self.drawable_count()).get(i).map_or(&[], |&p| slice(p, n)) }
    }

    pub(crate) fn indices(&self, i: usize) -> &[u16] {
        let n = self.drawable_count();
        unsafe {
            let counts = slice(csmGetDrawableIndexCounts(self.model), n);
            let lists = slice(csmGetDrawableIndices(self.model), n);
            match (counts.get(i), lists.get(i)) {
                (Some(&c), Some(&p)) => slice(p, count(c)),
                _ => &[],
            }
        }
    }
}
