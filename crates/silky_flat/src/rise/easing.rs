use std::cell::RefCell;
use std::rc::Rc;

use crate::rise::constants::LUT_N;

/// 缓存的缓动表最多保留这么多条曲线（实际只用到寥寥几条）
const LUT_CACHE: usize = 8;

thread_local! {
    static LUTS: RefCell<Vec<(Bezier, Rc<EasingLut>)>> = const { RefCell::new(Vec::new()) };
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bezier {
    pub x1: f32,
    pub y1: f32,
    pub x2: f32,
    pub y2: f32,
}

impl Bezier {
    pub const CSS_RISE: Self = Self {
        x1: 0.22,
        y1: 1.0,
        x2: 0.36,
        y2: 1.0,
    };

    #[must_use]
    pub fn sanitized(self) -> Self {
        fn cx(v: f32) -> f32 {
            if v.is_finite() {
                v.clamp(0.0, 1.0)
            } else {
                0.0
            }
        }
        fn cy(v: f32) -> f32 {
            if v.is_finite() {
                v.clamp(-4.0, 4.0)
            } else {
                0.0
            }
        }
        Self {
            x1: cx(self.x1),
            y1: cy(self.y1),
            x2: cx(self.x2),
            y2: cy(self.y2),
        }
    }

    pub fn eval(self, t: f32) -> f32 {
        self.sanitized().eval_sanitized(t)
    }

    /// 求解与界面运行时的过渡（crate::Curve）是同一份：带括号的牛顿法，平坦的退化端点（如 x1 = x2 = 0）也稳
    fn eval_sanitized(self, t: f32) -> f32 {
        crate::Curve::new(self.x1, self.y1, self.x2, self.y2).eval(t)
    }
}

pub struct EasingLut {
    table: Box<[f32; LUT_N + 1]>,
}

impl EasingLut {
    /// 同一条曲线共用一张表。建表要对 1025 个点各求解一次贝塞尔：每片叶子各建一张时，
    /// 打开一条上百片叶子（标题、列表项、表格单元格）的长回复，第一帧光建表就要三十多毫秒
    pub fn shared(bezier: Bezier) -> Rc<Self> {
        let bezier = bezier.sanitized();
        LUTS.with_borrow_mut(|cache| {
            if let Some((_, lut)) = cache.iter().find(|(b, _)| *b == bezier) {
                return lut.clone();
            }
            let lut = Rc::new(Self::new(bezier));
            if cache.len() >= LUT_CACHE {
                cache.remove(0);
            }
            cache.push((bezier, lut.clone()));
            lut
        })
    }

    pub fn new(bezier: Bezier) -> Self {
        let bezier = bezier.sanitized();
        let inv = 1.0 / LUT_N as f32;
        // 直接在堆上分配零值切片后转为固定大小 Box 数组，消除 Debug 构建下 4KB 栈临时变量开销
        let mut table: Box<[f32; LUT_N + 1]> = vec![0.0f32; LUT_N + 1]
            .into_boxed_slice()
            .try_into()
            .expect("长度恒为 LUT_N + 1");
        for (i, v) in table.iter_mut().enumerate() {
            *v = bezier.eval_sanitized(i as f32 * inv);
        }
        Self { table }
    }

    #[inline]
    pub fn eval(&self, p: f32) -> f32 {
        if !(p > 0.0) {
            return self.table[0];
        }
        if p >= 1.0 {
            return self.table[LUT_N];
        }
        let x = p * LUT_N as f32;
        let i = (x as usize).min(LUT_N - 1);
        let f = x - i as f32;
        let (a, b) = (self.table[i], self.table[i + 1]);
        a + (b - a) * f
    }
}