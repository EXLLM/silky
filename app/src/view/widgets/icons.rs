use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use silky_flat::*;

use crate::theme::look;
use crate::util::alpha_linear;

#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Icon {
    Menu,
    Sliders,
    Close,
    Refresh,
    Trash,
    Check,
    Chat,
    /// 铅笔：编辑消息
    Edit,
    /// 逆时针回转箭头：重试回答
    Retry,
    /// 分叉：开对话分支
    Branch,
    /// 四角星：联网搜索
    Globe,
    /// 四角星：API 配置、MCP 服务器
    Wrench,
    /// 声波：语音合成
    Wave,
    /// 风景画：视觉小说的背景图
    Image,
    /// 半身像：头像与名字
    User,
    /// 水滴：液态玻璃
    Drop,
    /// 四角星：思考过程
    Spark,
    /// 尖括号：进入下一层
    ChevronRight,
    /// 尖括号：返回上一层
    ChevronLeft,
    /// 三角：播放视频
    Play,
    /// 箭头落进托盘：下载、保存
    Download,
    /// 框里探出一个箭头：在浏览器里预览
    Open,
    /// 折了角的纸：附件里的文件
    File,
    /// 框里一个提示符：本地 agent 运行的命令
    Terminal,
    /// 文件夹：项目
    Folder,
}

struct Pen<'a> {
    pb: &'a mut Sketch,
    o: Point<Px>,
    s: f32,
}

impl Pen<'_> {
    fn p(&self, x: f32, y: f32) -> Point<Px> {
        Point::new(self.o.x + Px(x * self.s), self.o.y + Px(y * self.s))
    }
    fn m(&mut self, x: f32, y: f32) {
        let p = self.p(x, y);
        self.pb.move_to(p);
    }
    fn l(&mut self, x: f32, y: f32) {
        let p = self.p(x, y);
        self.pb.line_to(p);
    }
    fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32) {
        self.m(x0, y0);
        self.l(x1, y1);
    }
    fn arc(&mut self, r: f32, large: bool, sweep: bool, x: f32, y: f32) {
        let to = self.p(x, y);
        self.pb.arc_to(Point::new(Px(r * self.s), Px(r * self.s)), 0.0, large, sweep, to);
    }
    fn cubic(&mut self, c1: (f32, f32), c2: (f32, f32), to: (f32, f32)) {
        let (a, b, t) = (self.p(c1.0, c1.1), self.p(c2.0, c2.1), self.p(to.0, to.1));
        self.pb.cubic_to(a, b, t);
    }
    fn circle(&mut self, cx: f32, cy: f32, r: f32) {
        self.m(cx + r, cy);
        self.arc(r, false, true, cx - r, cy);
        self.arc(r, false, true, cx + r, cy);
        self.pb.close();
    }
}

fn draw(kind: Icon, p: &mut Pen) {
    match kind {
        Icon::Menu => {
            p.line(4.0, 7.0, 20.0, 7.0);
            p.line(4.0, 12.0, 20.0, 12.0);
            p.line(4.0, 17.0, 14.0, 17.0);
        }
        Icon::Sliders => {
            p.line(4.0, 8.0, 7.5, 8.0);
            p.line(12.5, 8.0, 20.0, 8.0);
            p.circle(10.0, 8.0, 2.5);
            p.line(4.0, 16.0, 11.5, 16.0);
            p.line(16.5, 16.0, 20.0, 16.0);
            p.circle(14.0, 16.0, 2.5);
        }
        Icon::Close => {
            p.line(6.0, 6.0, 18.0, 18.0);
            p.line(18.0, 6.0, 6.0, 18.0);
        }
        Icon::Refresh => {
            p.m(20.0, 12.0);
            p.arc(8.0, true, true, 12.0, 4.0);
            p.cubic((14.3, 4.0), (16.4, 4.9), (18.0, 6.5));
            p.l(20.0, 8.5);
            p.m(20.0, 4.0);
            p.l(20.0, 8.5);
            p.l(15.5, 8.5);
        }
        Icon::Trash | Icon::Globe | Icon::Wrench => spark(p),
        Icon::Check => {
            p.m(5.0, 12.5);
            p.l(10.0, 17.0);
            p.l(19.0, 7.0);
        }
        Icon::Chat => {
            p.m(20.0, 14.5);
            p.arc(2.0, false, true, 18.0, 16.5);
            p.l(8.0, 16.5);
            p.l(4.0, 20.0);
            p.l(4.0, 6.0);
            p.arc(2.0, false, true, 6.0, 4.0);
            p.l(18.0, 4.0);
            p.arc(2.0, false, true, 20.0, 6.0);
            p.pb.close();
        }
        Icon::Edit => {
            p.m(15.5, 5.0);
            p.l(19.0, 8.5);
            p.l(8.5, 19.0);
            p.l(4.5, 19.5);
            p.l(5.0, 15.5);
            p.pb.close();
            p.line(13.0, 7.5, 16.5, 11.0);
        }
        Icon::Retry => {
            p.m(4.0, 12.0);
            p.arc(8.0, true, false, 12.0, 4.0);
            p.cubic((9.7, 4.0), (7.6, 4.9), (6.0, 6.5));
            p.l(4.0, 8.5);
            p.m(4.0, 4.0);
            p.l(4.0, 8.5);
            p.l(8.5, 8.5);
        }
        Icon::Branch => {
            p.line(6.0, 3.5, 6.0, 15.5);
            p.circle(18.0, 6.0, 2.5);
            p.circle(6.0, 18.0, 2.5);
            p.m(18.0, 8.5);
            p.arc(9.5, false, true, 8.5, 18.0);
        }
        Icon::Download => {
            download_arrow(p, 0.0);
            download_tray(p, 0.0);
        }
        Icon::Open => {
            open_frame(p);
            open_arrow(p, 0.0);
        }
        Icon::File => {
            p.m(13.5, 3.5);
            p.l(7.0, 3.5);
            p.arc(2.0, false, false, 5.0, 5.5);
            p.l(5.0, 18.5);
            p.arc(2.0, false, false, 7.0, 20.5);
            p.l(17.0, 20.5);
            p.arc(2.0, false, false, 19.0, 18.5);
            p.l(19.0, 9.0);
            p.pb.close();
            p.m(13.5, 3.5);
            p.l(13.5, 9.0);
            p.l(19.0, 9.0);
        }
        Icon::Terminal => {
            p.m(6.0, 4.5);
            p.l(18.0, 4.5);
            p.arc(2.5, false, true, 20.5, 7.0);
            p.l(20.5, 17.0);
            p.arc(2.5, false, true, 18.0, 19.5);
            p.l(6.0, 19.5);
            p.arc(2.5, false, true, 3.5, 17.0);
            p.l(3.5, 7.0);
            p.arc(2.5, false, true, 6.0, 4.5);
            p.pb.close();
            p.m(7.5, 9.0);
            p.l(10.5, 12.0);
            p.l(7.5, 15.0);
            p.line(12.5, 15.0, 16.5, 15.0);
        }
        Icon::Play => {
            p.m(8.5, 5.5);
            p.l(18.5, 12.0);
            p.l(8.5, 18.5);
            p.pb.close();
        }
        Icon::Wave => {
            p.line(4.0, 10.5, 4.0, 13.5);
            p.line(8.0, 7.5, 8.0, 16.5);
            p.line(12.0, 4.5, 12.0, 19.5);
            p.line(16.0, 8.0, 16.0, 16.0);
            p.line(20.0, 10.5, 20.0, 13.5);
        }
        Icon::Image => {
            p.m(6.0, 4.0);
            p.l(18.0, 4.0);
            p.arc(2.0, false, true, 20.0, 6.0);
            p.l(20.0, 18.0);
            p.arc(2.0, false, true, 18.0, 20.0);
            p.l(6.0, 20.0);
            p.arc(2.0, false, true, 4.0, 18.0);
            p.l(4.0, 6.0);
            p.arc(2.0, false, true, 6.0, 4.0);
            p.pb.close();
            p.circle(9.0, 9.0, 1.8);
            p.m(20.0, 15.0);
            p.l(15.5, 10.5);
            p.l(6.0, 20.0);
        }
        Icon::User => {
            p.circle(12.0, 8.0, 3.8);
            p.m(4.5, 20.0);
            p.cubic((4.5, 16.0), (7.8, 13.5), (12.0, 13.5));
            p.cubic((16.2, 13.5), (19.5, 16.0), (19.5, 20.0));
        }
        Icon::Drop => {
            p.m(12.0, 2.8);
            p.cubic((10.6, 6.6), (5.5, 10.4), (5.5, 14.6));
            p.cubic((5.5, 18.4), (8.4, 21.2), (12.0, 21.2));
            p.cubic((15.6, 21.2), (18.5, 18.4), (18.5, 14.6));
            p.cubic((18.5, 10.4), (13.4, 6.6), (12.0, 2.8));
            p.pb.close();
            p.m(9.0, 14.5);
            p.cubic((9.0, 16.4), (10.2, 17.8), (12.0, 18.1));
        }
        Icon::Spark => spark(p),
        Icon::Folder => {
            p.m(5.5, 4.5);
            p.l(9.3, 4.5);
            p.l(11.3, 7.0);
            p.l(18.5, 7.0);
            p.arc(2.0, false, true, 20.5, 9.0);
            p.l(20.5, 17.5);
            p.arc(2.0, false, true, 18.5, 19.5);
            p.l(5.5, 19.5);
            p.arc(2.0, false, true, 3.5, 17.5);
            p.l(3.5, 6.5);
            p.arc(2.0, false, true, 5.5, 4.5);
            p.pb.close();
        }
        Icon::ChevronRight => {
            p.line(9.5, 6.0, 15.5, 12.0);
            p.line(15.5, 12.0, 9.5, 18.0);
        }
        Icon::ChevronLeft => {
            p.line(14.5, 6.0, 8.5, 12.0);
            p.line(8.5, 12.0, 14.5, 18.0);
        }
    }
}

/// 四角星：思考过程、联网搜索、API 配置等
fn spark(p: &mut Pen) {
    p.m(12.0, 3.0);
    p.cubic((12.6, 8.4), (15.6, 11.4), (21.0, 12.0));
    p.cubic((15.6, 12.6), (12.6, 15.6), (12.0, 21.0));
    p.cubic((11.4, 15.6), (8.4, 12.6), (3.0, 12.0));
    p.cubic((8.4, 11.4), (11.4, 8.4), (12.0, 3.0));
    p.pb.close();
}

fn download_arrow(p: &mut Pen, dy: f32) {
    p.line(12.0, 4.0 + dy, 12.0, 14.5 + dy);
    p.m(7.5, 10.0 + dy);
    p.l(12.0, 14.5 + dy);
    p.l(16.5, 10.0 + dy);
}

fn download_tray(p: &mut Pen, dy: f32) {
    p.m(5.0, 15.0 + dy);
    p.l(5.0, 19.0 + dy);
    p.l(19.0, 19.0 + dy);
    p.l(19.0, 15.0 + dy);
}

fn open_frame(p: &mut Pen) {
    p.m(11.0, 4.5);
    p.l(6.5, 4.5);
    p.arc(2.0, false, false, 4.5, 6.5);
    p.l(4.5, 17.5);
    p.arc(2.0, false, false, 6.5, 19.5);
    p.l(17.5, 19.5);
    p.arc(2.0, false, false, 19.5, 17.5);
    p.l(19.5, 13.0);
}

fn open_arrow(p: &mut Pen, d: f32) {
    let k = d * std::f32::consts::FRAC_1_SQRT_2;
    p.line(11.0 + k, 13.0 - k, 19.0 + k, 5.0 - k);
    p.m(13.5 + k, 5.0 - k);
    p.l(19.0 + k, 5.0 - k);
    p.l(19.0 + k, 10.5 - k);
}

fn partial_check(p: &mut Pen, k: f32) {
    const PTS: [(f32, f32); 3] = [(5.0, 12.5), (10.0, 17.0), (19.0, 7.0)];
    let seg = |a: (f32, f32), b: (f32, f32)| (b.0 - a.0).hypot(b.1 - a.1);
    let total = seg(PTS[0], PTS[1]) + seg(PTS[1], PTS[2]);
    let mut left = total * k.clamp(0.0, 1.0);
    p.m(PTS[0].0, PTS[0].1);
    for w in PTS.windows(2) {
        let l = seg(w[0], w[1]);
        let f = (left / l).min(1.0);
        p.l(w[0].0 + (w[1].0 - w[0].0) * f, w[0].1 + (w[1].1 - w[0].1) * f);
        left -= l;
        if left <= 0.0 {
            break;
        }
    }
}

pub(crate) fn paint_check(pane: &mut Pane, at: Point<Px>, size: f32, color: Hsl, k: f32) {
    if k <= 0.0 || !icon_shown(Icon::Check) {
        return;
    }
    if k >= 1.0 {
        if let Some(path) = cached(Part::Icon(Icon::Check), size) {
            pane.draw_path_at(&path, at, color);
        }
        return;
    }
    let mut pb = Sketch::new();
    partial_check(&mut Pen { pb: &mut pb, o: at, s: size / 24.0 }, k);
    if let Ok(path) = pb.stroke(&icon_stroke(size)) {
        pane.draw_path(path, color);
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct DownloadPose {
    pub(crate) arrow_dy: f32,
    pub(crate) arrow_a: f32,
    pub(crate) tray_dy: f32,
    pub(crate) tray_a: f32,
    /// 对勾画出了多少、多浓
    pub(crate) check_k: f32,
    pub(crate) check_a: f32,
    /// 整个图标的水平位移（没存成时摇一摇）
    pub(crate) dx: f32,
}

impl DownloadPose {
    pub(crate) const REST: Self = Self { arrow_dy: 0.0, arrow_a: 1.0, tray_dy: 0.0, tray_a: 1.0, check_k: 0.0, check_a: 0.0, dx: 0.0 };
}

pub(crate) fn paint_download(pane: &mut Pane, b: Rect<Px>, color: Hsl, pose: DownloadPose) {
    let size = f32::from(b.width);
    let s = size / 24.0;
    let o = Point::new(b.x + Px(pose.dx * s), b.y);
    let tint = |a: f32| alpha_linear(color, color.a * a.min(1.0));
    for (part, a, dy) in [(Part::Tray, pose.tray_a, pose.tray_dy), (Part::Arrow, pose.arrow_a, pose.arrow_dy)] {
        if a <= 0.004 {
            continue;
        }
        if let Some(path) = cached(part, size) {
            pane.draw_path_at(&path, Point::new(o.x, o.y + Px(dy * s)), tint(a));
        }
    }
    if pose.check_k > 0.0 && pose.check_a > 0.004 {
        let mut pb = Sketch::new();
        partial_check(&mut Pen { pb: &mut pb, o, s }, pose.check_k);
        if let Ok(path) = pb.stroke(&icon_stroke(size)) {
            pane.draw_path(path, tint(pose.check_a));
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct OpenPose {
    /// 箭头沿右上的斜线往外探出的距离
    pub(crate) arrow_d: f32,
    pub(crate) arrow_a: f32,
    pub(crate) frame_a: f32,
    pub(crate) check_k: f32,
    pub(crate) check_a: f32,
    /// 整个图标的水平位移（打不开时摇一摇）
    pub(crate) dx: f32,
}

impl OpenPose {
    pub(crate) const REST: Self = Self { arrow_d: 0.0, arrow_a: 1.0, frame_a: 1.0, check_k: 0.0, check_a: 0.0, dx: 0.0 };
}

pub(crate) fn paint_open(pane: &mut Pane, b: Rect<Px>, color: Hsl, pose: OpenPose) {
    let size = f32::from(b.width);
    let s = size / 24.0;
    let o = Point::new(b.x + Px(pose.dx * s), b.y);
    let tint = |a: f32| alpha_linear(color, color.a * a.min(1.0));
    if pose.frame_a > 0.004 {
        if let Some(path) = cached(Part::OpenFrame, size) {
            pane.draw_path_at(&path, o, tint(pose.frame_a));
        }
    }
    if pose.arrow_a > 0.004 {
        if let Some(path) = cached(Part::OpenArrow, size) {
            let k = pose.arrow_d * std::f32::consts::FRAC_1_SQRT_2 * s;
            pane.draw_path_at(&path, Point::new(o.x + Px(k), o.y - Px(k)), tint(pose.arrow_a));
        }
    }
    if pose.check_k > 0.0 && pose.check_a > 0.004 {
        let mut pb = Sketch::new();
        partial_check(&mut Pen { pb: &mut pb, o, s }, pose.check_k);
        if let Ok(path) = pb.stroke(&icon_stroke(size)) {
            pane.draw_path(path, tint(pose.check_a));
        }
    }
}

fn icon_stroke(size: f32) -> StrokeOptions {
    StrokeOptions::default()
        .with_line_width((1.8 * size / 24.0).max(1.0))
        .with_line_cap(LineCap::Round)
        .with_line_join(LineJoin::Round)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Part {
    Icon(Icon),
    Arrow,
    Tray,
    OpenFrame,
    OpenArrow,
    StarFill,
    StarEdge,
}

const STROKE_CACHE_MAX: usize = 256;

thread_local! {
    /// （部件，边长）→ 构造好的路径（原点在图标左上角，没有旋转）。画的时候平移过去，转着的按角度转一下边界（Path::rotated）：
    /// 构造要拆曲线、描边、求并集（一个图标几到几十微秒），每帧都画的图标不必每帧重新构造
    static STROKES: RefCell<HashMap<(Part, u32), Option<Rc<Path>>>> = RefCell::new(HashMap::new());
}

fn cached(part: Part, size: f32) -> Option<Rc<Path>> {
    STROKES.with_borrow_mut(|cache| {
        if cache.len() >= STROKE_CACHE_MAX {
            cache.clear();
        }
        cache.entry((part, size.to_bits())).or_insert_with(|| build_part(part, size).map(Rc::new)).clone()
    })
}

const ALL: [Icon; 25] = [
    Icon::Menu,
    Icon::Sliders,
    Icon::Close,
    Icon::Refresh,
    Icon::Trash,
    Icon::Check,
    Icon::Chat,
    Icon::Edit,
    Icon::Retry,
    Icon::Branch,
    Icon::Globe,
    Icon::Wrench,
    Icon::Wave,
    Icon::Image,
    Icon::User,
    Icon::Drop,
    Icon::Spark,
    Icon::ChevronRight,
    Icon::ChevronLeft,
    Icon::Play,
    Icon::Download,
    Icon::Open,
    Icon::File,
    Icon::Terminal,
    Icon::Folder,
];
const _: () = {
    let mut i = 0;
    while i < ALL.len() {
        assert!(ALL[i] as usize == i);
        i += 1;
    }
};

pub(crate) const STAR: [u32; 2] = [ALL.len() as u32, ALL.len() as u32 + 1];

pub(crate) fn icon_path(n: u32, size: f32) -> Path {
    let part = match ALL.get(n as usize) {
        Some(kind) => Part::Icon(*kind),
        None if n == STAR[0] => Part::StarFill,
        None => Part::StarEdge,
    };
    let path = cached(part, size);
    path.map_or_else(|| Sketch::new().fill(FillRule::EvenOdd).unwrap_or_else(|_| unreachable!("空的路径")), |p| (*p).clone())
}

fn build_part(part: Part, size: f32) -> Option<Path> {
    let s = size / 24.0;
    let o = Point::new(Px(0.0), Px(0.0));
    let mut pb = Sketch::new();
    let mut pen = Pen { pb: &mut pb, o, s };
    match part {
        Part::Icon(kind) => draw(kind, &mut pen),
        Part::Arrow => download_arrow(&mut pen, 0.0),
        Part::Tray => download_tray(&mut pen, 0.0),
        Part::OpenFrame => open_frame(&mut pen),
        Part::OpenArrow => open_arrow(&mut pen, 0.0),
        Part::StarFill | Part::StarEdge => star_outline(&mut pen),
    }
    match part {
        Part::StarFill => pb.fill(FillRule::EvenOdd),
        Part::StarEdge => pb.stroke(&StrokeOptions::default().with_line_width((1.6 * s).max(1.0)).with_line_join(LineJoin::Round)),
        _ => pb.stroke(&icon_stroke(size)),
    }
    .ok()
}

/// 页面自定义里关掉的图标存在 hidden_icons 的哪一位：删过的图标（加号、扬声器、停止）留着空位，存下来的设置不错位
const SAVED_BIT: [u32; 25] = [0, 2, 3, 4, 5, 6, 7, 8, 9, 10, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27];

pub(crate) const fn icon_bit(kind: Icon) -> u32 {
    1 << SAVED_BIT[kind as usize]
}

pub(crate) fn icon_shown(kind: Icon) -> bool {
    look().hidden_icons & icon_bit(kind) == 0
}

/// 主页面的按钮（顶栏的对话管理、设置，视觉小说的设置、退出）是否显示
pub(crate) fn buttons_shown() -> bool {
    crate::MOBILE || look().main_buttons
}

const STAR_C: (f32, f32) = (12.0, 12.9);

fn star_outline(p: &mut Pen) {
    use std::f32::consts::{FRAC_PI_2, PI};
    const R_OUT: f32 = 9.3;
    const R_IN: f32 = 3.9;
    for i in 0..10 {
        let (r, a) = (if i % 2 == 0 { R_OUT } else { R_IN }, i as f32 * PI / 5.0 - FRAC_PI_2);
        let (x, y) = (STAR_C.0 + r * a.cos(), STAR_C.1 + r * a.sin());
        if i == 0 { p.m(x, y) } else { p.l(x, y) }
    }
    p.pb.close();
}

pub(crate) fn paint_star(pane: &mut Pane, o: Point<Px>, size: f32, color: Hsl, turns: f32) {
    let s = size / 24.0;
    let rot = (turns.fract() * std::f32::consts::TAU).sin_cos();
    let c = Point::new(Px(STAR_C.0 * s), Px(STAR_C.1 * s));
    for part in [Part::StarFill, Part::StarEdge] {
        if let Some(path) = cached(part, size) {
            pane.draw_path_at(&path.rotated(c, rot), o, color);
        }
    }
}
