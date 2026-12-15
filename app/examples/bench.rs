//! 离屏跑真的界面、量各种操作下的帧耗时，不开窗口（见 silky_flat 的 platform/headless.rs）。
//!
//! ```sh
//! SILKY_FRAME_STATS=1 cargo run --release --example bench -- [截图目录]
//! ```
//!
//! 用临时目录里现造的设置与对话，不碰用户自己的数据；要量别的外观（玻璃、背景图、天空）时用 SILKY_BENCH_SETTINGS 指一份设置 JSON。
//! 每个场景打印一段 profile.rs 的统计（tree / draw / gpu 是中位数 / 最大值），给了截图目录时每个场景结束存一张 PNG。
//!
//! ```sh
//! cargo run --release --example bench -- <截图目录> verify [种子数]
//! ```
//!
//! verify-scroll 同样对照，但一直滚着（对话、设置面板），专门对滚动途中只重放的帧。
//!
//! verify 随机操作，隔几帧把增量画出来的画面与同一时刻整个重画的逐像素对照，对不上的两张都存下来。
//! 界面自己不是按时刻求值的状态（逐行入场的波）在对照的那两遍重画里会往前走，偶尔的一两次对不上先看是不是它

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use silky_flat::platform::headless::Headless;
use silky_flat::{Px, Size};

/// 与主程序一样（界面空闲时要调用它的 mi_collect）
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

const W: f32 = 1280.0;
const H: f32 = 860.0;

fn markdown(i: usize) -> String {
    let mut s = format!("## 第 {i} 条回复\n\n这是一段用来测量排版与绘制的**正文**，中英文混排：the quick brown fox jumps over the lazy dog，行内代码 `fn main()`，还有一个[链接](https://example.com)。\n\n");
    s.push_str("1. 第一项：把界面从头到尾重建一遍要多久\n2. 第二项：只动了一个光标，别的都没变\n   - 嵌套的一项，带着*斜体*与~~删除线~~\n   - 再来一项\n3. 第三项\n\n");
    s.push_str("```rust\nfn fib(n: u64) -> u64 {\n    match n {\n        0 | 1 => n,\n        _ => fib(n - 1) + fib(n - 2),\n    }\n}\n```\n\n");
    s.push_str("| 名称 | 数值 | 说明 |\n|---|---:|---|\n| 布局 | 1.2 | 每帧重算 |\n| 绘制 | 0.8 | 每帧重画 |\n\n> 引用：保留下来的东西不用再算一遍。\n\n");
    s.push_str("最后一段：滚动的时候内容只是平移，悬停的时候只有一个按钮换了底色，光标闪烁的时候只有两个像素宽的一条在变。\n");
    s
}

/// 现造的数据目录
fn fixture(root: &Path, conversations: usize, rounds: usize) {
    let _ = std::fs::remove_dir_all(root);
    let cfg = root.join("config/silky");
    let conv = root.join("data/silky/conversations");
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::create_dir_all(&conv).unwrap();
    // SILKY_BENCH_SETTINGS：另给一份设置（开玻璃、换背景……）
    let settings = std::env::var("SILKY_BENCH_SETTINGS").ok().map_or_else(|| b"{}".to_vec(), |p| std::fs::read(p).unwrap());
    std::fs::write(cfg.join("settings.json"), settings).unwrap();
    for c in 0..conversations {
        let id = 1000 + c as u64;
        let messages: Vec<serde_json::Value> = (0..rounds)
            .flat_map(|i| {
                [
                    serde_json::json!({"role": "user", "text": format!("第 {i} 个问题：为什么每一帧都要把整棵元素树重建一遍？")}),
                    serde_json::json!({"role": "assistant", "text": markdown(i)}),
                ]
            })
            .collect();
        let v = serde_json::json!({
            "id": id, "title": format!("对话 {c}：排版与绘制的测量"), "created": 1_700_000_000_000u64 + id, "updated": 1_700_000_000_000u64 + id * 60_000,
            "model": "test", "messages": messages,
        });
        std::fs::write(conv.join(format!("{id}.json")), serde_json::to_vec(&v).unwrap()).unwrap();
    }
}

struct Bench {
    h: Headless,
    shots: Option<PathBuf>,
}

impl Bench {
    fn settle(&self) {
        self.h.settle(Duration::from_millis(400), Duration::from_secs(6));
    }

    fn shot(&self, name: &str) {
        self.save(name, self.h.screenshot().expect("截图"));
    }

    fn save(&self, name: &str, (w, h, data): (u32, u32, Vec<u8>)) {
        let Some(dir) = &self.shots else { return };
        image::RgbaImage::from_raw(w, h, data).expect("尺寸对得上").save(dir.join(format!("{name}.png"))).expect("存截图");
    }

    /// 量一个场景：f 每帧被调用一次（参数是第几帧），之后按刷新节奏跑 d 这么久
    fn scenario(&self, name: &str, d: Duration, mut f: impl FnMut(&Headless, u32)) {
        self.settle();
        let _ = self.h.take_stats();
        let period = Duration::from_micros(6944);
        // SILKY_BENCH_SPIN：两帧之间忙等而不是睡，处理器不降频，前后对比才作数
        let spin = std::env::var_os("SILKY_BENCH_SPIN").is_some();
        let (start, mut next, mut n, mut frames, mut busy) = (Instant::now(), Instant::now(), 0u32, 0u32, Duration::ZERO);
        while start.elapsed() < d {
            let t = Instant::now();
            self.h.pump();
            f(&self.h, n);
            n += 1;
            if self.h.frame() {
                frames += 1;
            }
            busy += t.elapsed();
            next += period;
            let now = Instant::now();
            if next > now && spin {
                while Instant::now() < next {
                    std::hint::spin_loop();
                }
            } else if next > now {
                std::thread::sleep(next - now);
            } else {
                next = now;
            }
        }
        let secs = start.elapsed().as_secs_f32();
        println!("== {name}：{frames} 帧 / {n} 次刷新，主线程占用 {:.1}%", busy.as_secs_f32() / secs * 100.0);
        println!("{}", self.h.take_stats());
        self.settle();
        self.shot(name);
    }
}

/// 随机操作一阵，每隔几帧把增量画出来的画面与同一时刻整个重画的对照。返回对不上的次数
fn verify(b: &Bench, seed: u64, frames: u32) -> u32 {
    let mut s = seed | 1;
    let mut rnd = move |n: u64| {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s % n
    };
    let (mut bad, mut checks, mut log) = (0, 0, Vec::<String>::new());
    let (mut x, mut y) = (W * 0.5, H * 0.5);
    for n in 0..frames {
        b.h.pump();
        if n % 3 == 0 {
            let what = match rnd(20) {
                0..=7 => {
                    (x, y) = (rnd(W as u64) as f32, rnd(H as u64) as f32);
                    b.h.mouse_move(x, y);
                    format!("move {x} {y}")
                }
                8..=10 => {
                    let dy = rnd(240) as f32 - 120.0;
                    b.h.wheel(x, y, dy);
                    format!("wheel {x} {y} {dy}")
                }
                11 => {
                    b.h.click(36.0, 28.0);
                    "history".into()
                }
                12 => {
                    b.h.click(W - 24.0, 24.0);
                    "settings".into()
                }
                13..=14 => {
                    b.h.key("a", Some("a"));
                    "type".into()
                }
                15 => {
                    b.h.key("escape", None);
                    "escape".into()
                }
                16..=17 => {
                    b.h.click(x, y);
                    format!("click {x} {y}")
                }
                _ => "wait".into(),
            };
            log.push(what);
        }
        let drew = b.h.frame();
        let still = n % 60 == 59;
        if still {
            b.h.settle(Duration::from_millis(200), Duration::from_millis(1200));
        }
        if (still || (n % 5 == 4 && drew)) && !b.h.timed_layers_moving() {
            checks += 1;
            let before = b.h.screenshot().ok();
            let (diff, r) = b.h.verify(3).expect("对照");
            if diff > 0 {
                bad += 1;
                if bad <= 12 {
                    println!("第 {n} 帧对不上：{diff} 个像素，范围 {r:?}；最近的操作：{:?}", &log[log.len().saturating_sub(6)..]);
                    b.shot(&format!("bad-{seed}-{n}-full"));
                    if let Some(shot) = before {
                        b.save(&format!("bad-{seed}-{n}"), shot);
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_micros(5000));
    }
    println!("种子 {seed}：对照 {checks} 次，对不上 {bad} 次");
    bad
}

/// 一直滚着，滚动途中（含直接更新平表、不走动画层的滚动）的画面与同一时刻整个重画的对照。返回对不上的次数。
/// 入场的字隔一阵才有空档：只在没有按时间求值的层的帧上对照
fn verify_scroll(b: &Bench, seed: u64, frames: u32, x: f32, y: f32) -> u32 {
    let mut s = seed | 1;
    let mut rnd = move |n: u64| {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s % n
    };
    let (mut bad, mut checks, mut dy) = (0, 0, 20.0);
    for n in 0..frames {
        b.h.pump();
        if n % 90 == 0 {
            dy = (rnd(60) as f32 + 1.5) * if rnd(2) == 0 { 1.0 } else { -1.0 };
        }
        if n % 3 == 0 {
            b.h.wheel(x, y, dy * 0.37);
        }
        let drew = b.h.frame();
        if n % 11 == 10 && drew && !b.h.timed_layers_moving() {
            checks += 1;
            let before = b.h.screenshot().ok();
            let (diff, r) = b.h.verify(3).expect("对照");
            if diff > 0 {
                bad += 1;
                if bad <= 6 {
                    println!("滚动第 {n} 帧对不上：{diff} 个像素，范围 {r:?}");
                    b.shot(&format!("scroll-bad-{seed}-{n}-full"));
                    if let Some(shot) = before {
                        b.save(&format!("scroll-bad-{seed}-{n}"), shot);
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_micros(4000));
    }
    println!("滚动途中，种子 {seed}：对照 {checks} 次，对不上 {bad} 次");
    // 没采到任何帧也算验证失败，避免把跳过全部对照当作通过。
    bad + u32::from(checks == 0)
}

fn main() {
    let root = std::env::temp_dir().join(format!("silky-bench-{}", std::process::id()));
    fixture(&root, 40, 24);
    // SAFETY: 还没有别的线程
    unsafe {
        std::env::set_var("XDG_CONFIG_HOME", root.join("config"));
        std::env::set_var("XDG_DATA_HOME", root.join("data"));
    }
    let shots = std::env::args().nth(1).map(PathBuf::from);
    if let Some(d) = &shots {
        std::fs::create_dir_all(d).unwrap();
    }
    let only = std::env::args().nth(2);
    let h = Headless::launch(Size::new(Px(W), Px(H)), 1.5, Duration::from_micros(6944), silky_chat::launch);
    let b = Bench { h, shots };
    let _ = b.h.take_stats();
    let want = |name: &str| only.as_deref().is_none_or(|o| name.contains(o));
    b.settle();
    println!("== 00-launch\n{}", b.h.take_stats());
    b.shot("00-launch");
    // 打开对话记录抽屉，点第一条
    b.h.click(36.0, 28.0);
    b.settle();
    b.shot("01-history");
    b.h.click(150.0, 190.0);
    b.settle();
    b.h.click(W - 200.0, H * 0.5);
    b.settle();
    b.shot("02-chat");

    if only.as_deref() == Some("verify") {
        let seeds: u64 = std::env::args().nth(3).and_then(|v| v.parse().ok()).unwrap_or(4);
        let bad: u32 = (1..=seeds).map(|s| verify(&b, s * 7919, 900)).sum();
        let _ = std::fs::remove_dir_all(&root);
        std::process::exit(i32::from(bad > 0));
    }
    if only.as_deref() == Some("verify-scroll") {
        let seeds: u64 = std::env::args().nth(3).and_then(|v| v.parse().ok()).unwrap_or(4);
        let mut bad: u32 = (1..=seeds).map(|s| verify_scroll(&b, s * 7919, 900, W * 0.5, H * 0.5)).sum();
        b.h.click(W - 36.0, 28.0);
        b.settle();
        bad += (1..=seeds).map(|s| verify_scroll(&b, s * 104_729, 900, W - 200.0, H * 0.5)).sum::<u32>();
        let _ = std::fs::remove_dir_all(&root);
        std::process::exit(i32::from(bad > 0));
    }
    let s = Duration::from_secs(2);
    if want("idle") {
        b.scenario("10-idle", s, |_, _| {});
    }
    if want("hover") {
        b.scenario("11-hover-topbar", s, |h, n| h.mouse_move(if n % 12 < 6 { 36.0 } else { 90.0 }, if n % 12 < 6 { 28.0 } else { 300.0 }));
    }
    if want("type") {
        b.h.click(W * 0.5, H - 40.0);
        b.scenario("12-type", s, |h, n| {
            if n % 16 == 0 {
                h.key("a", Some("a"));
            }
        });
    }
    if want("scroll") {
        b.scenario("13-scroll", s, |h, n| {
            if n % 4 == 0 {
                h.wheel(W * 0.5, H * 0.5, if (n / 120) % 2 == 0 { 40.0 } else { -40.0 });
            }
        });
    }
    if want("drawer") {
        b.scenario("14-drawer", s, |h, n| {
            if n % 100 == 0 {
                h.click(36.0, 28.0);
            }
        });
        // 点遮罩收起来
        b.h.click(W - 200.0, H * 0.5);
        b.settle();
    }
    if want("history-hover") {
        // 抽屉开着，光标沿对话列表上下划：亮条一行行跟着走
        b.h.click(36.0, 28.0);
        b.settle();
        b.scenario("15-history-hover", s, |h, n| {
            let k = (n % 240) as f32;
            h.mouse_move(150.0, 160.0 + if k < 120.0 { k } else { 240.0 - k } * 4.0);
        });
        b.h.click(W - 200.0, H * 0.5);
        b.settle();
    }
    if want("settings") {
        b.h.click(W - 36.0, 28.0);
        b.settle();
        b.shot("20-settings");
        b.scenario("21-settings-hover", s, |h, n| h.mouse_move(W - 200.0, 120.0 + (n % 200) as f32 * 2.0));
        b.scenario("22-settings-scroll", s, |h, n| {
            if n % 4 == 0 {
                h.wheel(W - 200.0, H * 0.5, if (n / 120) % 2 == 0 { -40.0 } else { 40.0 });
            }
        });
    }
    let _ = std::fs::remove_dir_all(&root);
    // 显卡上下文在线程局部里：不走析构，直接结束进程
    std::process::exit(0);
}
