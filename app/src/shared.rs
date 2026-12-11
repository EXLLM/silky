use std::cell::Cell;

/// 消息列表的 paint 闭包回写给 ChatView 的测量结果
#[derive(Default)]
pub(crate) struct ViewSharedState {
    pub(crate) viewport: Cell<(f32, f32)>,
    pub(crate) content_h: Cell<f32>,
    /// 消息区在窗口里的范围（逻辑像素：x、y、宽、高）：滚动时光标在它里面才算碰到滑过的内容（见 fluid::slide）
    pub(crate) area: Cell<[f32; 4]>,
}
