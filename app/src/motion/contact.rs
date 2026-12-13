//! 单位质量的端点冲量。上一事件的接触侧也要保留，指针可能一帧跨过整条轨道。
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Contact {
    Left,
    Inside,
    Right,
}

impl Contact {
    pub(crate) fn at(over: f32) -> Self {
        if over < 0.0 {
            Self::Left
        } else if over > 0.0 {
            Self::Right
        } else {
            Self::Inside
        }
    }

    pub(crate) fn enter(&mut self, over: f32, speed: f32, gain: f32, limit: f32) -> f32 {
        let side = Self::at(over);
        if std::mem::replace(self, side) != side && speed * over > 0.0 {
            (speed * gain).clamp(-limit, limit)
        } else {
            0.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn impulse_only_on_outward_entry() {
        let mut side = Contact::Inside;
        let mut hit = |x, v| side.enter(x, v, 0.55, 1600.0);
        assert_eq!(hit(1., 1000.), 550.);
        assert_eq!(hit(2., 1000.), 0.);
        assert_eq!(hit(-1., -1000.), -550.);
        assert_eq!(hit(0., 0.), 0.);
        assert_eq!(hit(-1., 1000.), 0.);
        assert_eq!(hit(1., 5000.), 1600.);
        assert_eq!(hit(-1., -5000.), -1600.);
    }
}
