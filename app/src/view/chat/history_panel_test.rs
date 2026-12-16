//! history_panel.rs 的测试。

use std::time::Duration;

use silky_flat::platform::headless::Headless;

use super::*;
use crate::data::store::{ConvMeta, Conversation, StoredMsg, StoredRole};
use crate::view::ChatRoot;

const W: f32 = 400.0;
    const H: f32 = 600.0;
    const N: u64 = 14;
    /// 列表顶边
    const LIST_TOP: f32 = 204.0;

    #[test]
    fn relative_time_buckets() {
        let now = 1_760_000_000_000u64;
        assert_eq!(relative_time(now - 5_000, now), "刚刚");
        assert_eq!(relative_time(now - 5 * 60_000, now), "5 分钟前");
        assert_eq!(relative_time(now - 3 * 3_600_000, now), "3 小时前");
        assert_eq!(relative_time(now - 30 * 3_600_000, now), "昨天");
        assert_eq!(relative_time(now - 3 * 86_400_000, now), "3 天前");
        assert_eq!(relative_time(0, now), "1970-01-01");
        assert_eq!(civil_from_days(20_000), (2024, 10, 4));
    }

    #[test]
    fn deletion_springs_ease_out_without_overshooting() {
        let from = 100.0;
        let motion = DeleteMotion::new(from, W, 0.0);
        let slide_end = motion.slide.settle();
        let reflow_end = motion.reflow.settle();
        assert!(motion.slide.value(0.15) < from + (W - from) * 0.5);
        assert!(motion.reflow.value(slide_end + 0.15) < 0.5);
        assert!(reflow_end - slide_end > 0.30);
        let mut last = (from, 0.0);
        for i in 0..=120 {
            let t = reflow_end * f64::from(i) / 120.0;
            let pose = (motion.slide.value(t), motion.reflow.value(t));
            assert!(pose.0 >= last.0 && pose.0 <= W);
            assert!(pose.1 >= last.1 && pose.1 <= 1.0);
            last = pose;
        }
        assert_eq!(motion.reflow.at(slide_end), (0.0, 0.0));
        assert_eq!(motion.slide.at(slide_end), (W, 0.0));
        assert_eq!(motion.reflow.at(reflow_end), (1.0, 0.0));
    }

    #[test]
    fn overlapping_gaps_keep_positions_and_hit_testing_in_sync() {
        let exit = |index, start| ExitingRow {
            id: index as u64, index, title: Str::default(), sub: String::new(), warn: 0.0,
            motion: DeleteMotion::new(100.0, W, start),
        };
        let first = exit(1, 0.0);
        let start = first.motion.slide.settle();
        let end = first.motion.reflow.settle();
        let span = end - start;
        let mut rows = [first, exit(3, span * 0.5)];
        let at = start + span * 0.75;
        let spacing = RowSpacing::new(&rows, at);
        assert!(spacing.top(2) < 2.0 * spacing.pitch && spacing.top(2) > spacing.pitch);
        assert_eq!(spacing.at(spacing.top(2) + ROW_H * 0.5, GRIP_INSET), Some(2));
        assert_eq!(spacing.at(spacing.top(4) + ROW_H * 0.5, GRIP_INSET), Some(4));

        let before = RowSpacing::new(&rows, end).top(4);
        rows[1].index -= 1;
        let after = RowSpacing::new(&rows[1..], end).top(3);
        assert!((before - after).abs() < 0.001, "第一个空位收完时，第二个空位之后的记录继续沿原轨迹移动");
    }

    /// id 从 1 起，越大的越靠前（第 0 行是 N）
    fn store(n: u64) -> Store {
        let msg = |text: String| StoredMsg { role: StoredRole::User, text: text.into(),
        speaker: 0,
        heard: None, hidden: Vec::new(), timers: Vec::new(), attachments: Vec::new(), sources: Vec::new(), calls: Vec::new(), took: Default::default(), ghost: false };
        let conv = |id: u64| {
            let title = if id.is_multiple_of(3) { format!("第 {id} 个对话：标题很长很长，一行放不下的会截断成省略号 and more") } else { format!("第 {id} 个对话") };
            Conversation { id, title: title.clone(), created: id, updated: id * 86_400_000, model: String::new(), messages: vec![msg(title)], meta: ConvMeta::default(),
            mark: Default::default(),
        }
        };
        Store::blank((1..=n).map(conv).collect())
    }

    fn row_y(i: usize, off: f32) -> f32 {
        // 标题两行、按钮、间距之后是列表
        LIST_TOP + i as f32 * row_pitch() + ROW_H * 0.5 - off
    }

    /// 对话抽屉的内容与确认卡片并排放在窗口里（不经根的抽屉遮罩），世界是整个 ChatRoot：抽屉发的事件由根真的处理
    fn fixture(w: &World, ui: &mut Ui<World>) {
        static PAGE: Skin = block().full();
        static LIST: Skin = block().abs(0.0, 0.0).size(W, H).hidden();
        static CARDS: Skin = block().pin(0.0, 0.0, 0.0, W).hidden();
        ui.node(&PAGE, 0, |ui| {
            ui.view(&LIST, 1, &w.history.flat);
            ui.view(&CARDS, 2, &w.history.cards);
        });
    }

    /// 同根的逐帧：抽屉里的“当前对话”跟着聊天页走（点开一行之后，聊天页换了对话）
    fn follow(w: &mut World, _: &mut Fx<World>) -> bool {
        let shown = w.history.shown;
        w.history.sync(shown, w.chat.conv_id);
        false
    }

    struct Test {
        h: Headless,
    }

    impl Test {
        fn new(n: u64, scale: f32) -> Self {
            // 这里测的是不带上拉搜索的抽屉：搜索框在标题下面、列表从 LIST_TOP 起（上拉搜索见 pull.rs）
            let mut page = look();
            (page.history_pull_search, page.history_pull_room) = (false, false);
            crate::theme::set_look(page, false);
            let h = Headless::launch(Size::new(Px(760.0), Px(H)), scale, Duration::from_millis(8), move |rt| {
                rt.open(PaneOptions { background: silky_flat::Srgba::from(current_theme().panel), ..PaneOptions::default() }, move |fx| {
                    let root = ChatRoot::with_store(store(n), fx);
                    let page = FlatView::filling(fx.typesetter(), |_, _| {}, fixture);
                    (root, Screen::new(page).preparing(follow))
                })
                .expect("开离屏窗口");
            });
            Self { h }
        }

        fn open(n: u64, scale: f32) -> Self {
            let t = Self::new(n, scale);
            t.rest();
            t.h.act(|w: &mut World, fx| {
                // 聊天页先开着倒数第二个对话（最新的是第 0 行）
                let ChatRoot { chat, store, avatars, .. } = w;
                chat.load_conversation(N - 1, store, avatars, fx);
                let flat = w.history.flat.clone();
                flat.prime(w);
                w.history.on_open();
                w.history.set_room(CardRoom { pane: (760.0, H), panel: W });
                w.history.sync(true, w.chat.conv_id);
            });
            t
        }

        fn rest(&self) {
            self.h.run_for(Duration::from_millis(2500));
        }
        fn panel<R>(&self, f: impl FnOnce(&mut HistoryPanel, &Store, &mut Fx<World>) -> R) -> R {
            self.h.act(|w: &mut World, fx| f(&mut w.history, &w.store, fx))
        }
        /// 只读地看抽屉（不算改过世界）
        fn look<R>(&self, f: impl FnOnce(&HistoryPanel) -> R) -> R {
            self.h.look(|w: &World| f(&w.history))
        }
        /// 聊天页此刻开着哪个对话：点开一行、新建对话都落在这里
        fn chat_at(&self) -> Option<u64> {
            self.h.look(|w: &World| w.chat.conv_id)
        }
        /// 记录里还有几个对话，某个还在不在
        fn saved(&self) -> usize {
            self.h.look(|w: &World| w.store.len())
        }
        fn has(&self, id: u64) -> bool {
            self.h.look(|w: &World| w.store.get(id).is_some())
        }
        fn down(&self, x: f32, y: f32) {
            self.h.mouse_move(x, y);
            self.h.input(RawInput::PointerDown(PointerDown { button: Button::Left, at: Point::new(Px(x), Px(y)), mods: Mods::default(), clicks: 1 }));
        }
        fn drag(&self, x: f32, y: f32) {
            self.h.input(RawInput::PointerMove(PointerMove { at: Point::new(Px(x), Px(y)), held: Some(Button::Left), mods: Mods::default() }));
            self.h.run_for(Duration::from_millis(40));
        }
        fn up(&self, x: f32, y: f32) {
            self.h.input(RawInput::PointerUp(PointerUp { button: Button::Left, at: Point::new(Px(x), Px(y)), mods: Mods::default(), clicks: 1 }));
        }
    }

    #[test]
    fn hover_rewrites_only_history() {
        Headless::with_virtual_time(|| {
            let t = Test::open(N, 1.0);
            t.rest();
            let writes = silky_flat::profile::measure_writes(|| {
                t.h.mouse_move(200.0, row_y(5, 0.0));
                t.h.run_for(Duration::from_millis(32));
            });
            assert_eq!(t.look(|p| p.hover), Some(N - 5));
            assert_eq!(writes.root_prepares, 0);
            assert_eq!(writes.tables, 1);
        });
    }

    #[test]
    fn rows_open_on_click_and_the_keyboard_moves_the_bar() {
        let t = Test::open(N, 1.0);
        t.rest();
        assert_eq!(t.chat_at(), Some(N - 1));
        t.h.click(200.0, 125.0);
        assert_eq!(t.chat_at(), None, "点新建：聊天页换成空的新对话");
        t.h.click(200.0, row_y(3, 0.0));
        assert_eq!(t.chat_at(), Some(N - 3), "点一行：聊天页打开那个对话");
        assert_eq!(t.look(|p| p.hover), None, "点开之后亮条回到当前对话上");
        // 光标指过一行：亮条留在那里；↑↓ 从那里接着走，回车打开
        t.h.mouse_move(200.0, row_y(5, 0.0));
        t.h.mouse_move(600.0, 300.0);
        assert_eq!(t.look(|p| p.hover), Some(N - 5));
        t.panel(|p, store, fx| {
            p.key("down", store, fx);
            p.key("enter", store, fx);
        });
        assert_eq!(t.chat_at(), Some(N - 6));
        t.rest();
        assert!(!t.h.frame_pending() || t.h.run_for(Duration::from_millis(400)) == 0, "静止时不要帧");
        // 移到视口外的行：滚过去
        t.panel(|p, store, fx| (0..7).for_each(|_| p.key("down", store, fx)));
        t.rest();
        assert!(t.look(|p| p.scroll.pos()) > 100.0);
    }

    #[test]
    fn dragging_a_row_right_asks_and_deleting_takes_the_card_back() {
        let t = Test::open(N, 1.0);
        t.rest();
        let y = row_y(2, 0.0);
        // 拖得不够：推回去，也不算点击
        t.down(120.0, y);
        t.drag(150.0, y);
        assert!(t.look(|p| p.cards_shown()), "跟手的时候卡片就往外拉");
        t.up(150.0, y);
        t.rest();
        assert!(t.chat_at() == Some(N - 1) && t.saved() == N as usize && !t.look(|p| p.cards_shown() || p.asking()));
        // 拖过门限：停住等确认，拖出抽屉也不丢
        t.down(120.0, y);
        for x in [160.0, 260.0, 420.0] {
            t.drag(x, y);
        }
        t.up(420.0, y);
        t.rest();
        assert!(t.look(|p| p.asking()) && t.chat_at() == Some(N - 1) && t.saved() == N as usize);
        let shown = t.h.look(|w: &World| w.store.get(N - 2).map(|c| c.shown_title().to_string()));
        assert_eq!(Some(t.look(|p| p.rename.text.clone())), shown, "改名框填上那一行的标题");
        // 卡片在抽屉右缘之外、与那一行居中：左下角是“删除”，点了就放进回收站
        let (x, by) = delete_button(y);
        let from = t.look(|p| p.swipe.borrow().offset(N - 2));
        let row_top = |id| t.look(|p| {
            let e = p.flat.engine().borrow();
            let title = format!("第 {id} 个对话");
            let row = e.rows().iter().enumerate().find(|(i, _)| e.text_of(*i) == title).expect("对话标题在列表里").1;
            e.seen(row.id).expect("对话标题已经排版")[1]
        });
        let before = row_top(N - 3);
        let above = row_top(N);
        let content = t.look(|p| p.scroll.view().content());
        t.h.click(x, by);
        assert!(!t.has(N - 2), "记录里没有了那个对话");
        assert_eq!(t.saved(), N as usize - 1);
        assert_eq!(t.h.look(|w: &World| w.store.trashed().iter().map(|c| c.id).collect::<Vec<_>>()), vec![N - 2], "在回收站里");
        t.h.run_for(Duration::from_millis(80));
        let wait = t.look(|p| {
            let exiting = p.exiting.borrow();
            let row = exiting.iter().find(|r| r.id == N - 2).expect("已删除的行还在往右滑");
            assert_eq!(row.index, 2);
            assert_eq!(visible_index(2, &exiting), 3, "下一行等退场结束后补位");
            let frame = p.flat.engine().borrow().now;
            assert!(row.motion.slide.value(frame) > from);
            let start = row.motion.slide.settle();
            let sample = start + (row.motion.reflow.settle() - start) * 0.4;
            Duration::from_secs_f64(sample - frame)
        });
        assert!((row_top(N - 3) - before).abs() < 0.5, "右滑还在进行，下方的行在等空位");
        t.h.run_for(wait);
        let during = row_top(N - 3);
        assert!(during < before - 1.0 && during > before - row_pitch() + 1.0, "下方的行正在上移");
        assert!((row_top(N) - above).abs() < 0.5, "删除处上方的行保持原位");
        let shrinking = t.look(|p| p.scroll.view().content());
        assert!(shrinking < content && shrinking > content - row_pitch());
        t.h.click(100.0, during + 8.0);
        assert_eq!(t.chat_at(), Some(N - 3), "移动中的行仍能按屏幕位置点开");
        t.rest();
        assert!(t.look(|p| !p.cards_shown() && !p.asking()));
        assert!(t.look(|p| p.exiting.borrow().is_empty()));
        assert!((row_top(N - 3) - (before - row_pitch())).abs() < 0.5, "补齐一行的距离");
        assert!((t.look(|p| p.scroll.view().content()) - (content - row_pitch())).abs() < 0.5);
        assert!(!t.h.frame_pending() || t.h.run_for(Duration::from_millis(400)) == 0, "静止时不要帧");
    }

    /// 编辑卡片左下角“删除”按钮的中心（窗口坐标），卡片与 y 那一行居中
    fn delete_button(y: f32) -> (f32, f32) {
        let top = (y - CARD_H * 0.5).clamp(CARD_MARGIN, H - CARD_MARGIN - CARD_H);
        (W + CARD_GAP + CARD_PAD + 20.0, top + CARD_H - CARD_PAD - 17.0)
    }

    /// 右下角的按钮（第一页的“编辑”、改标题那一页的“保存”）
    fn last_button(y: f32) -> (f32, f32) {
        (W + CARD_GAP + CARD_W - CARD_PAD - 20.0, delete_button(y).1)
    }

    #[test]
    fn the_card_renames_and_an_empty_name_goes_back_to_the_first_message() {
        let t = Test::open(N, 1.0);
        t.rest();
        let y = row_y(1, 0.0);
        t.down(120.0, y);
        for x in [160.0, 260.0, 420.0] {
            t.drag(x, y);
        }
        t.up(420.0, y);
        t.rest();
        assert!(t.look(|p| p.asking()));
        // 点“编辑”：换成改标题那一页，改名框聚焦
        let (x, by) = last_button(y);
        t.h.click(x, by);
        t.rest();
        assert!(t.look(|p| p.editing.is_some() && p.asking()));
        assert!(t.h.act(|w: &mut World, fx| w.history.renaming(fx.pane())), "改名框聚焦");
        t.h.act(|w: &mut World, _| w.history.rename.reset_to("  新的\n名字 "));
        // 同一个地方现在是“保存”：卡片收回、列表里换成新名字
        t.h.click(x, by);
        t.rest();
        let title = |id: u64| t.h.look(|w: &World| w.store.get(id).map(|c| c.shown_title().to_string()));
        assert_eq!(title(N - 1), Some("新的 名字".into()));
        assert!(!t.look(|p| p.asking()));
        // 留空：恢复按第一条消息取的标题
        t.panel(|p, _, _| p.swipe.get_mut().open_card(N - 1, "x".into()));
        t.panel(|p, _, fx| {
            p.editing = Some(0.0);
            p.rename.reset_to("");
            p.save(fx);
        });
        t.rest();
        assert_eq!(title(N - 1), Some(format!("第 {} 个对话", N - 1)));
    }

    #[test]
    fn a_row_still_coming_in_is_not_dragged_until_it_can_be_seen() {
        let t = Test::open(N, 1.0);
        t.h.run_for(Duration::from_millis(60));
        let y = row_y(4, 0.0);
        t.down(120.0, y);
        t.drag(200.0, y);
        assert!(!t.look(|p| p.cards_shown()), "还没露出来");
        t.rest();
        // 看得清了：从光标此刻的位置算起
        t.drag(205.0, y);
        t.drag(330.0, y);
        t.up(330.0, y);
        t.rest();
        assert!(t.look(|p| p.asking()));
    }

    /// 入场、退场途中：标题、按钮照抽屉条目的曲线（Drawer），行照 EntryMotion，差不超过一帧
    #[test]
    fn history_rows_start_after_configured_delay() {
        use crate::view::widgets::drawer::Drawer;
        let t = Test::open(N, 1.0);
        let frame = 0.0085;
        let m = look().history_entry.paced();
        let ease = DRAWER_EASE;
        let mut d = Drawer::new();
        d.set_open(true, 0.0);
        let row = |k: usize, t: f64| {
            let delay = m.delay + m.stagger * k as f32;
            let v = ease.eval((t as f32 - delay) / m.duration);
            (0.0, -26.0 * (1.0 - v), v)
        };
        // (挪开的 x、y，不透明度)
        let pose = |text: &str| {
            t.look(|p| {
                let e = p.flat.engine().borrow();
                let i = (0..e.rows().len()).find(|&i| e.text_of(i) == text).expect("有这一行");
                let l = e.layer.borrow();
                let n = l.nodes[e.slot_of(i) as usize];
                let [x, y] = l.shift(&n);
                (x, y, l.opacity(&n))
            })
        };
        let near = |got: (f32, f32, f32), want: &dyn Fn(f64) -> (f32, f32, f32), at: f64, who: &str| {
            let (a, b) = (want(at - frame), want(at + frame));
            let ok = |v: f32, a: f32, b: f32, e: f32| v >= a.min(b) - e && v <= a.max(b) + e;
            assert!(ok(got.0, a.0, b.0, 0.1) && ok(got.1, a.1, b.1, 0.1) && ok(got.2, a.2, b.2, 0.004), "{who} 在 {at:.3}s：{got:?}，应在 {a:?} 与 {b:?} 之间");
        };
        let item = |d: &Drawer, i: usize, t: f64| {
            let v = d.item(i, t);
            (-ITEM_SHIFT * (1.0 - v), 0.0, v)
        };
        let clock = || t.look(|p| p.flat.engine().borrow().now);
        assert!(t.h.frame());
        let opened = clock();
        // 以实际画出的帧为准：离屏驱动忙时，run_for 末尾未必刚好画过一帧。
        let step = |ms: u64| {
            t.h.run_for(Duration::from_millis(ms));
            clock() - opened
        };
        for _ in 0..14 {
            let at = step(48);
            near(pose("对话"), &|t| item(&d, 0, t), at, "标题");
            near(pose("新建对话"), &|t| item(&d, 1, t), at, "按钮");
            for k in [0usize, 3] {
                near(pose(&format!("第 {} 个对话", [N, 0, 0, N - 3][k])), &|t| row(k, t), at, &format!("第 {k} 行"));
            }
        }
        // 走到一半收起：从此刻的样子折返，没有延迟；行原地淡出
        t.panel(|p, _, _| p.sync(false, Some(N - 1)));
        assert!(t.h.frame());
        let from = clock() - opened;
        d.set_open(false, from);
        for _ in 0..6 {
            let at = step(24);
            near(pose("对话"), &|t| item(&d, 0, t.max(from)), at, "标题收起");
            let (x, y, a) = pose(&format!("第 {N} 个对话"));
            assert!(x == 0.0 && y.abs() < 1.5 && a < 1.0, "行原地淡出：{x} {y} {a}");
        }
        t.rest();
        assert_eq!(pose("对话"), (-ITEM_SHIFT, 0.0, 0.0));
        assert_eq!(pose(&format!("第 {N} 个对话")).2, 0.0);
    }

    #[test]
    fn history_pictures() {
        use crate::view::gold_test as gold;
        if !gold::enabled() { return; }
        // 第二种：行之间有空隙、亮条带投影
        let plain = look();
        let mut spaced = plain;
        (spaced.history_gap_on, spaced.history_gap, spaced.history_blend) = (!plain.history_gap_on, 6.5, !plain.history_blend);
        for (variant, (scale, page)) in [(1.0, plain), (1.0, spaced), (1.25, spaced), (1.5, plain)].into_iter().enumerate() {
            crate::theme::set_look(page, false);
            let t = Test::open(N, scale);
            t.rest();
            assert_eq!(f32::from(t.look(|p| p.scroll.area().y)), LIST_TOP, "列表顶边");
            for (k, (hover, dy)) in [(4usize, 0.0f32), (2, 40.0)].into_iter().enumerate() {
                if dy > 0.0 {
                    t.h.mouse_move(200.0, 400.0);
                    t.h.wheel(200.0, 400.0, -dy);
                    t.h.run_for(Duration::from_millis(1200));
                }
                t.panel(|p, store, _| p.hover = store.nth(hover).map(|c| c.id));
                t.h.mouse_move(700.0, 20.0);
                t.h.run_for(Duration::from_millis(900));
                let (w, _, rgba) = t.h.screenshot().expect("历史离屏画面");
                gold::picture(&format!("history-{variant}-s{scale}-{k}"), &(w, rgba));
            }
        }
    }
