//! 消息进入视口所需的可见高度。

pub(crate) const TRIGGER_PX: f32 = 14.0;

pub(crate) fn reveals(top: f32, h: f32, vh: f32) -> bool {
    (top + h).min(vh) - top.max(0.0) >= TRIGGER_PX.min(h * 0.5)
}
