//! 平表的布局约束、长度与对齐方式。

use crate::Px;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Display {
    /// 子元素自上而下排列、横向撑满
    #[default]
    Block,
    Flex,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Overflow {
    #[default]
    Visible,
    Hidden,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Position {
    #[default]
    Relative,
    Absolute,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum FlexDirection {
    #[default]
    Row,
    Column,
    RowReverse,
    ColumnReverse,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum FlexWrap {
    #[default]
    NoWrap,
    Wrap,
    /// 同 Wrap 折成几行，各行的项数尽量一样多（五项折两行是三加二，不是四加一）
    Balance,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AlignItems {
    Start,
    End,
    Center,
    Stretch,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum JustifyContent {
    Start,
    End,
    Center,
    SpaceBetween,
}

/// 布局长度：像素、父元素尺寸的分数，或自动
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Extent {
    Px(Px),
    Ratio(f32),
    #[default]
    Auto,
}

impl From<Px> for Extent {
    fn from(p: Px) -> Self {
        Extent::Px(p)
    }
}

/// 测量时可用的空间
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Room {
    Exact(Px),
    Min,
    Max,
}

impl Room {
    pub fn exact(&self) -> Option<Px> {
        match self {
            Room::Exact(p) => Some(*p),
            _ => None,
        }
    }
}
