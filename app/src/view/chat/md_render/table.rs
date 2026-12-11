//! 表格：列宽的估算与单元格的留白，表格的行，横着滚的 SideScroll。

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use silky_flat::rise::{CharRiseConfig, Reveal, RiseCache};
use silky_flat::*;
use silky_flat::{block, col, row, Scroller, Skin, Ui};

use crate::consts::LINE_HEIGHT;
use crate::text::flash::CopyFlash;
use crate::text::markdown::{Align, Block, Doc, Leaf};
use crate::text::message::{ThinkCard, ThinkFrame};
use crate::theme::Theme;
use crate::util::snap_px;
use crate::view::chat::load_front::LoadFront;
use crate::view::chat::md_motion::*;
use crate::view::chat::render::ListSeat;
use crate::view::World;
use silky_flat::rise::select::Wave;

use super::*;

/// 表格单元格左右的内边距；列多时收窄，八列的表在手机上内边距能占去一半宽度
pub(super) const CELL_PAD: f32 = 12.0;
pub(super) const CELL_PAD_TIGHT: f32 = 8.0;
/// 单元格上下的内边距：折成两行的格子，字不贴着横线
pub(super) const CELL_PAD_Y: f32 = 8.0;
pub(super) const TIGHT_COLS: usize = 5;
/// 估计的字宽往宽里放一点（粗体、字体差异）：估窄了的话词会在最后一个字母前被断开
pub(super) const CELL_EM_SLACK: f32 = 1.1;
/// 一列的基准宽度最多按这么宽的词算（em）：很长的链接、路径不独占一整张表
pub(super) const CELL_WORD_CAP: f32 = 8.0;
/// 一列至少这么宽（em，字不够的按字数）：“生态成熟度”这样的表头不至于一行一个字
pub(super) const CELL_MIN_EM: f32 = 4.0;
/// 各列的下限加起来比可用宽度还宽时，表格不再挤：各列按表身不折行的宽度定宽排开（字多的列最多这么宽，em；
/// 表头按下限折行，只有个数字的列不被表头撑宽），横向滚动。只按下限排的话字多的那列一行三四个字，整张表被它撑得很高
pub(super) const CELL_SCROLL_EM: f32 = 12.0;
/// 粗体（表头、加粗的格）比估计的字宽再宽一点：估窄了的话“Webpack”会在最后一个字母前断开
pub(super) const CELL_BOLD_SLACK: f32 = 1.12;

/// 一个字大概占几个 em。只用来给表格各列分宽度，不必准：宽字（中日韩、全角、表情）一个 em，其余按常见的比例
pub(super) fn char_em(c: char) -> f32 {
    if c.is_whitespace() {
        0.3
    } else if c as u32 >= 0x2E80 {
        1.0
    } else if c.is_ascii_punctuation() {
        0.38
    } else if c.is_ascii_uppercase() {
        0.68
    } else {
        0.56
    }
}

/// 单元格文字的估计宽度（px）：(最长的不可断的一段, 不折行)。宽字每个字都能断，西文按空格与连字符断
pub(super) fn cell_extent(text: &str, size: f32) -> (f32, f32) {
    let (mut natural, mut word, mut widest) = (0.0f32, 0.0f32, 0.0f32);
    for c in text.chars() {
        let w = char_em(c) * size * CELL_EM_SLACK;
        natural += w;
        if c.is_whitespace() {
            word = 0.0;
        } else if c as u32 >= 0x2E80 {
            word = 0.0;
            widest = widest.max(w);
        } else {
            word += w;
            widest = widest.max(word);
            if c == '-' || c == '/' {
                word = 0.0;
            }
        }
    }
    (widest.min(CELL_WORD_CAP * size), natural)
}

/// 各列不折行时最宽的那格（估计，px，不含内边距）
pub(super) fn column_naturals(rows: &[Vec<Leaf>], cols: usize, size: f32) -> Vec<f32> {
    (0..cols).map(|c| rows.iter().filter_map(|r| r.get(c)).map(|l| cell_extent(&l.text, size).1).fold(0.0, f32::max)).collect()
}

/// 各列的 (弹性基准, 伸展比例)：基准是这一列最长的词（至少 CELL_MIN_EM 个字宽）加内边距，放得下就不从词中间断开；
/// 多出来的宽度按各列不折行时的宽度分，字多的列宽、只有个数字的列窄。放不下时各列按基准等比收窄。
/// 原先各列一样宽，八列的表在手机上每列只剩两三个字宽，“4.6”这样的数字也被拆成几行
/// avail 为表格可用的宽度（0 为不知道）：各列的基准加起来放不下时改按滚动排（见 CELL_SCROLL_EM），返回值的第二项为 true
pub(super) fn column_widths(rows: &[Vec<Leaf>], cols: usize, size: f32, avail: f32) -> (Vec<(f32, f32)>, bool) {
    let naturals = column_naturals(rows, cols, size);
    let pad = 2.0 * cell_pad(cols);
    let least: Vec<f32> = (0..cols)
        .map(|c| {
            let word = rows.iter().filter_map(|r| r.get(c)).map(|l| cell_extent(&l.text, size).0).fold(0.0, f32::max) * CELL_BOLD_SLACK;
            word.max(naturals[c].min(CELL_MIN_EM * size)).ceil() + pad
        })
        .collect();
    let scroll = avail > 0.0 && least.iter().sum::<f32>() > avail;
    let body = if scroll && rows.len() > 1 { column_naturals(&rows[1..], cols, size) } else { naturals.clone() };
    let columns = (0..cols)
        .map(|c| {
            let basis = if scroll { least[c].max((body[c] * CELL_BOLD_SLACK).min(CELL_SCROLL_EM * size).ceil() + pad) } else { least[c] };
            (basis, naturals[c].max(size))
        })
        .collect();
    (columns, scroll)
}

pub(super) fn cell_pad(cols: usize) -> f32 {
    if cols >= TIGHT_COLS { CELL_PAD_TIGHT } else { CELL_PAD }
}

/// 正文用的各种字体
pub(in crate::view) struct Fonts {
    pub(in crate::view) ui: Typeface,
    pub(in crate::view) mono: Typeface,
    /// 粗体与标题：有真正粗体字形的字体族
    pub(in crate::view) bold: Typeface,
}

/// 写一条回复所需的上下文：叶子的序号、字节数随写随往后数
#[derive(Clone)]
pub(in crate::view) struct Md<'a> {
    pub(in crate::view) theme: &'a Theme,
    pub(in crate::view) fonts: &'a Fonts,
    pub(in crate::view) fg: Hsl,
    pub(in crate::view) now: f64,
    /// 动画时间轴上的此刻，各片叶子逐帧从这里取
    pub(in crate::view) time: &'a Rc<Cell<f64>>,
    pub(in crate::view) msg_id: u64,
    /// 消息所在的聊天页（主页或滑出去的旧页）：按钮的事件按它找到那一页
    pub(in crate::view) chat: u64,
    /// 这一页的保存按钮状态（代码块头上的下载、预览）
    pub(in crate::view) saves: &'a crate::view::widgets::motion::Saves,
    pub(in crate::view) caches: &'a [RiseCache],
    pub(in crate::view) cfg: CharRiseConfig,
    /// 加载动画（恢复的消息）：叶子按行放行、排进加载的波；否则接力
    pub(in crate::view) loading: bool,
    pub(in crate::view) hold: bool,
    pub(in crate::view) delay: f64,
    pub(in crate::view) frozen: bool,
    /// 滚出视口的段复位、滚回来时重播（已定稿、又没有编辑、朗读占着）
    pub(in crate::view) replay: bool,
    /// 排在视口外只量高度：不记正文的位置（见 Seg::Measure）
    pub(in crate::view) measuring: bool,
    /// 页面缩放重新分行、消息的高度还在伸缩（见 Sheet::smooth）：各段换了位置时滑过去
    pub(in crate::view) glide: bool,
    /// 加载动画的波
    pub(in crate::view) front: &'a Rc<LoadFront>,
    pub(in crate::view) next_leaf: usize,
    pub(in crate::view) bytes_before: usize,
    pub(in crate::view) chain: Rc<Cell<f64>>,
    /// 消息列表此刻滚到这条消息上缘以下多少（滚动位置减去消息的上缘）。上面的消息量出新高度时，
    /// 锚点补偿让滚动位置跟着挪，消息在视口里却没动：直接用滚动位置的话，这一挪被当成滚过去了，
    /// 视口里的段被判到视口外、复位，换宽度、缩放后看得见的字从头重播入场
    pub(in crate::view) scroll: f32,
    pub(in crate::view) area: &'a Rc<ListSeat>,
    /// 视口上面、下面各多排多少（CULL_MARGIN、RIDE_MARGIN）
    pub(in crate::view) cull: (f32, f32),
    /// 对话框跟着已开始入场的字拉伸（见 Reveal）
    pub(in crate::view) reveal: Option<Rc<Reveal>>,
    /// 正文的 (字号, 行高)：回复里是 BODY，思考过程里小一些
    pub(in crate::view) body: (f32, f32),
    /// 正文这一栏大概多宽（px，0 为不知道）：表格据此决定折行排下还是横向滚动（见 table）
    pub(in crate::view) width: f32,
    /// 复制变色与它的颜色：各片叶子按自己的字节位置取各字的进度（见 CopyFlash）
    pub(in crate::view) flash: Option<(CopyFlash, Hsl)>,
    /// 中断这条回复时扫过字的波（见 interrupt.rs）：按字在窗口里的位置取进度
    pub(in crate::view) wave: Option<Wave>,
    /// 思考过程展开后字重新入场（与加载同一道波，见 load_front.rs）
    pub(in crate::view) unfold: bool,
    /// 顶层的各段思维链；思考过程里面没有
    pub(in crate::view) thinks: Option<&'a Thinks<'a>>,
    /// 下一段思维链是第几段，以及前面几段思考过程的叶子字节数（思考过程的复制变色从 0 数起，与正文分开）
    pub(in crate::view) next_think: usize,
    pub(in crate::view) think_bytes: usize,
    /// 横着滚的表格各自滚到哪
    pub(in crate::view) sides: &'a RefCell<HashMap<usize, Rc<SideScroll>>>,
}

/// 一条回复的各段思考过程（见 Md::think）：各张的状态、这一帧的样子，颜色、宽度，窗口缩放比
pub(in crate::view) struct Thinks<'a> {
    pub(in crate::view) cards: &'a [ThinkCard],
    pub(in crate::view) frames: &'a [ThinkFrame],
    pub(in crate::view) theme: Theme,
    pub(in crate::view) ink: Hsl,
    pub(in crate::view) width: f32,
    pub(in crate::view) scale: f32,
    pub(in crate::view) flash: Option<(CopyFlash, Hsl)>,
    /// 光标停在哪一张的标题行上
    pub(in crate::view) hot: Option<usize>,
}

pub(super) type Pen<'f> = Ui<'f, World>;

impl Md<'_> {
    /// 表格的文字各自入场，外框、底色与线条由 TableDeco 跟着各行的入场画（见 md_motion.rs）。
    /// 各列的宽度按内容分（见 column_widths），每一行用同样的弹性参数，列就对得齐
    pub(super) fn table(&mut self, ui: &mut Pen, key: u64, aligns: &[Align], rows: &[Vec<Leaf>], fg: Hsl) {
        let cols = aligns.len().max(rows.iter().map(Vec::len).max().unwrap_or(0)).max(1);
        let (columns, scroll) = column_widths(rows, cols, CELL.0, self.width);
        let first = self.next_leaf;
        // 各列的基准只是最长的词，量内容宽度（对话框收缩到内容）时按它算的话表格窄得只剩最长的词。
        // 一条看不见的线撑出各列都不折行的宽度，排版时被表格的宽度截住
        let natural: f32 = column_naturals(rows, cols, CELL.0).iter().map(|w| w + 2.0 * cell_pad(cols)).sum();
        let fixed: f32 = columns.iter().map(|c| c.0).sum();
        let frame = ui.styled(if scroll { col().w(fixed) } else { col().w_full() });
        let cells: Vec<&'static Skin> = (0..cols)
            .map(|c| {
                let (basis, grow) = columns[c];
                let cell = row().pad_xy(cell_pad(cols), CELL_PAD_Y).min_w(basis);
                // 折行排：不比基准（最长的词、至少几个字宽）更窄，多出来的按内容分；滚动排：各列定宽
                let cell = if scroll { row().pad_xy(cell_pad(cols), CELL_PAD_Y).fixed().w(basis) } else { cell.share(basis, grow) };
                ui.styled(match aligns.get(c).copied().unwrap_or(Align::Left) {
                    Align::Left => cell,
                    Align::Center => cell.middle(),
                    Align::Right => cell.end(),
                })
            })
            .collect();
        let body = |me: &mut Self, ui: &mut Pen| {
            ui.node(frame, 0, |ui| {
                let seats = Rc::new(TableSeats::default());
                seats.rows.borrow_mut().resize(rows.len(), (0.0, 0.0));
                seats.edges.borrow_mut().resize(cols.saturating_sub(1), f32::NAN);
                let at = seats.clone();
                ui.spot(move |s| {
                    at.origin.set((f32::from(s.rest.left()), f32::from(s.rest.top())));
                    false
                });
                // 排在各行前面：画在文字底下。画的时候各行的位置都量好了
                let mut leaf = first;
                let enters: Vec<Enter> = rows
                    .iter()
                    .map(|r| {
                        let from = leaf;
                        leaf += r.len().min(cols);
                        me.enter_over(ui, from..leaf)
                    })
                    .collect();
                let deco = TableDeco { rows: enters, seats: seats.clone(), cols, ink: fg, reveal: me.reveal.clone() };
                ui.draw(&COVER, u64::MAX, move |d, w| deco.paint(d.bounds, w));
                if !scroll {
                    let s = ui.styled(block().h(0.0).w(natural).max_full());
                    ui.leaf(s, u64::MAX - 1);
                }
                for (r, cells_of) in rows.iter().enumerate() {
                    let head = r == 0;
                    ui.node(&TABLE_ROW, r as u64, |ui| {
                        let at = seats.clone();
                        ui.spot(move |s| {
                            if let Some(v) = at.rows.borrow_mut().get_mut(r) {
                                *v = (f32::from(s.rest.top()), f32::from(s.rest.bottom()));
                            }
                            false
                        });
                        for c in 0..cols {
                            ui.node(cells[c], c as u64, |ui| {
                                // 表头各格的右缘就是竖线的位置
                                if head && c + 1 < cols {
                                    let at = seats.clone();
                                    ui.spot(move |s| {
                                        if let Some(e) = at.edges.borrow_mut().get_mut(c) {
                                            *e = f32::from(s.rest.right());
                                        }
                                        false
                                    });
                                }
                                if let Some(l) = cells_of.get(c) {
                                    let weight = if head { Weight::SEMIBOLD } else { Weight::NORMAL };
                                    me.leaf(ui, 0, l, CELL, weight, if head { me.theme.text } else { fg }, Kind::Cell);
                                }
                            });
                        }
                    });
                }
            });
        };
        if !scroll {
            body(self, ui);
            return;
        }
        // 各列的下限加起来比可用宽度宽（列多、手机上）：表格定宽排开，左右滑动（滚轮按住 Shift）看被遮住的列，
        // 竖向的滚轮照常滚消息列表
        let side = self.sides.borrow_mut().entry(first).or_default().clone();
        ui.node(&FULL, key, |ui| {
            ui.scroller(&SIDE, 0, side.clone(), |ui| {
                if crate::MOBILE {
                    let (cid, id, leaf) = (self.chat, self.msg_id, first);
                    ui.on_drag(move |w, _, d| {
                        if let Some(c) = w.chat_by_id_mut(cid) {
                            c.drag_table(id, leaf, d);
                        }
                    });
                }
                body(self, ui);
            });
        });
    }
}

/// 横着滚的一块（列多的表格）：滚轮按住 Shift、触控板横着划，到头为止
#[derive(Default)]
pub(crate) struct SideScroll {
    pub(super) x: Cell<f32>,
    pub(super) view: Cell<f32>,
    pub(super) content: Cell<f32>,
    /// 触屏上按住时的位置
    pub(super) held: Cell<f32>,
}

impl SideScroll {
    pub(super) fn set(&self, x: f32) -> bool {
        let x = x.clamp(0.0, (self.content.get() - self.view.get()).max(0.0));
        self.x.replace(x) != x
    }

    /// 按着拖：at 为光标在框里的哪（按宽度算）
    pub(in crate::view) fn drag(&self, at: f32, start: bool) {
        let x = at * self.view.get();
        if start {
            self.held.set(self.x.get() + x);
        }
        self.set(self.held.get() - x);
    }
}

impl Scroller for SideScroll {
    fn measured(&self, view: Rect<Px>, content: f32) {
        self.view.set(f32::from(view.width));
        self.content.set(content);
    }

    fn step(&self, _: std::time::Instant, scale: f32) -> (f32, bool) {
        self.set(self.x.get());
        (snap_px(self.x.get(), scale), false)
    }

    fn wheel(&self, e: &WheelInput) -> bool {
        let d = e.delta.in_px(Px(LINE_HEIGHT));
        let by = f32::from(d.x) + if e.mods.shift { f32::from(d.y) } else { 0.0 };
        self.set(self.x.get() - by)
    }

    fn sideways(&self) -> bool {
        true
    }
}

/// 回复里有需要整行宽度的块（代码块、表格、分隔线、引用）：消息容器撑满可用宽度
pub(in crate::view) fn wants_full_width(doc: &Doc) -> bool {
    fn wide(blocks: &[Block]) -> bool {
        blocks.iter().any(|b| matches!(b, Block::Code { .. } | Block::Table { .. } | Block::Rule | Block::Quote(_)))
    }
    wide(&doc.blocks)
}
