//! AI 工作台的离屏测试：每个标签页能开、能切、能关；输入框能打字并改到设置；按钮点了生效；
//! 滚动可用；落定之后不再要帧。用空的 Store（Store::blank），不碰用户的数据

use std::time::Duration;

use silky_flat::platform::headless::Headless;
use silky_flat::*;

use super::{Studio, Tab};
use crate::data::store::Store;
use crate::view::{ChatRoot, World};

struct Test {
    h: Headless,
}

impl Test {
    fn new(size_: (f32, f32)) -> Self {
        let h = Headless::launch(Size::new(Px(size_.0), Px(size_.1)), 1.0, Duration::from_millis(8), |rt| {
            rt.open(PaneOptions::default(), |fx| {
                let root = ChatRoot::with_store(Store::blank(Vec::new()), fx);
                let screen = root.screen();
                (root, screen)
            })
            .expect("开离屏窗口");
        });
        let t = Self { h };
        t.run(1500);
        t
    }

    /// 走 ms 毫秒：每一帧由根推进工作台的滑入滑出
    fn run(&self, ms: u64) {
        self.h.run_for(Duration::from_millis(ms));
    }

    /// 走到安静为止，返回是不是安静下来了
    fn settle(&self, quiet: Duration, max: Duration) -> bool {
        self.h.settle(quiet, max)
    }

    /// 拿着整个世界做事（工作台的操作要记录与窗口）
    fn world<R>(&self, f: impl FnOnce(&mut World, &mut Fx<World>) -> R) -> R {
        self.h.act(f)
    }

    fn read<R>(&self, f: impl FnOnce(&Studio) -> R) -> R {
        self.h.look(|w: &World| f(&w.studio))
    }

    /// 同设置里点工作台的入口：根打开页面、把焦点交给它
    fn open(&self, tab: Tab) {
        self.world(|w, fx| w.open_studio(tab, fx));
        self.run(900);
    }

    fn close(&self) {
        self.world(|w, fx| w.close_studio(fx));
        self.run(1000);
    }

    fn projects(&self) -> usize {
        self.h.look(|w: &World| w.store.settings.projects.len())
    }

    fn world_nodes(&self) -> usize {
        self.h.look(|w: &World| w.store.settings.world.len())
    }

    fn project_name(&self, id: u64) -> Option<String> {
        self.h.look(|w: &World| w.store.settings.project(id).map(|p| p.name.clone()))
    }

    /// 页上此刻的字与它们的位置（窗口坐标）
    fn texts(&self) -> Vec<(String, Rect<f32>)> {
        self.h.look(|w: &World| {
            let e = w.studio.flat.engine().borrow();
            (0..e.rows().len())
                .filter_map(|i| {
                    let t = e.text_of(i);
                    (!t.is_empty()).then(|| (t.to_owned(), e.out(i)))
                })
                .collect()
        })
    }

    /// 点页上写着 label 的那一处（按钮、标签）。没有这个字就返回 false
    fn click_text(&self, label: &str) -> bool {
        let Some((_, b)) = self.texts().into_iter().find(|(t, _)| t == label) else {
            return false;
        };
        let (x, y) = (b.x + b.width * 0.5, b.y + b.height * 0.5);
        self.h.click(x, y);
        self.run(60);
        true
    }

    /// 让某个输入框得到焦点（光标在原来的地方）
    fn focus_edit(&self, id: u64) {
        self.world(|w, fx| {
            let flat = w.studio.flat.clone();
            flat.focus_edit(id, w, fx);
        });
        self.run(40);
    }

    fn typed(&self, s: &str) {
        for c in s.chars() {
            let k = c.to_string();
            self.h.key(&k, Some(&k));
        }
        self.run(60);
    }

    fn key(&self, key: &str) {
        self.h.key(key, None);
        self.run(40);
    }
}

#[test]
fn every_tab_opens_switches_and_closes() {
    let t = Test::new((520.0, 640.0));
    for tab in Tab::ALL {
        t.open(tab);
        assert!(t.read(|s| s.visible() && s.tab == tab), "{tab:?} 没打开");
        assert!(!t.texts().is_empty(), "{tab:?} 页上没有字");
        t.close();
        assert!(t.read(|s| !s.visible()), "{tab:?} 没收起");
    }
    // 不收起，直接在标签之间切换
    t.open(Tab::Projects);
    for tab in Tab::ALL {
        t.world(|w, fx| w.studio.set_tab(tab, &w.store, fx));
        t.run(300);
        assert!(t.read(|s| s.tab == tab), "没切到 {tab:?}");
    }
    t.close();
}

#[test]
fn typing_reaches_the_settings() {
    let t = Test::new((520.0, 640.0));
    t.world(|w, _| w.studio.add_project(&mut w.store));
    let id = t.read(|s| s.project);
    t.open(Tab::Projects);
    let before = t.project_name(id).expect("有这个项目");
    t.focus_edit(t.read(|s| s.name.id()));
    t.key("end");
    t.typed("测试");
    t.run(200);
    assert_eq!(t.project_name(id).as_deref(), Some(format!("{before}测试").as_str()));
    t.close();
}

#[test]
fn buttons_press_and_take_effect() {
    let t = Test::new((520.0, 640.0));
    t.open(Tab::Projects);
    assert_eq!(t.projects(), 0);
    assert!(t.click_text("新建项目"), "页上没有“新建项目”");
    t.run(300);
    assert_eq!(t.projects(), 1, "点了没有新建项目");
    t.close();
    // 带按下动画的按钮：先“…中”，再写进去
    t.open(Tab::World);
    assert_eq!(t.world_nodes(), 0);
    assert!(t.click_text("添加根节点"), "页上没有“添加根节点”");
    t.run(1500);
    assert_eq!(t.world_nodes(), 1, "点了没有加节点");
    t.close();
}

/// 删除角色：只给 TA 用的世界树子树、正则脚本跟着删，不留给 TA 的照旧（不留死节点）
#[test]
fn deleting_a_character_takes_its_world_subtree_with_it() {
    let t = Test::new((520.0, 640.0));
    let cid = t.world(|w, _| {
        w.studio.add_character(&mut w.store);
        w.studio.character
    });
    let (shared, rid) = t.world(|w, _| {
        let id = w.store.next_item_id();
        w.store.update_settings(|s| {
            s.world.push(crate::data::store::WorldEntry { id, name: "TA 的".into(), character: cid, ..Default::default() });
            s.world.push(crate::data::store::WorldEntry { id: id + 1, parent: id, keys: vec!["龙".into()], text: "x".into(), ..Default::default() });
            s.world.push(crate::data::store::WorldEntry { id: id + 2, name: "公共的".into(), ..Default::default() });
            s.regex.push(crate::data::store::RegexScript { id: id + 3, find: "/x/".into(), character: cid, ..Default::default() });
        });
        (id + 2, id + 3)
    });
    assert_eq!(t.world_nodes(), 3);
    t.world(|w, fx| w.studio.delete_character(cid, &mut w.store, fx));
    t.run(200);
    t.world(|w, _| {
        assert_eq!(w.store.settings.world.len(), 1, "只删掉这个角色的子树，公共的照旧");
        assert_eq!(w.store.settings.world[0].id, shared);
        assert!(w.store.settings.regex.iter().all(|r| r.id != rid), "正则脚本也跟着删");
        assert!(w.store.settings.characters.is_empty());
    });
}

#[test]
fn the_page_scrolls() {
    let t = Test::new((520.0, 560.0));
    t.open(Tab::Model);
    let before = t.read(|s| s.scroll.pos());
    t.h.wheel(260.0, 300.0, -300.0);
    t.run(1000);
    let after = t.read(|s| s.scroll.pos());
    assert!((after - before).abs() > 10.0, "滚轮没有滚动：{before} → {after}");
    t.close();
}

#[test]
fn a_page_at_rest_asks_for_no_frames() {
    let t = Test::new((520.0, 640.0));
    for tab in Tab::ALL {
        t.open(tab);
        assert!(t.settle(Duration::from_millis(300), Duration::from_secs(6)), "{tab:?} 没有落定");
        assert_eq!(t.h.run_for(Duration::from_millis(500)), 0, "{tab:?} 落定后还在要帧");
        t.close();
    }
}

/// Tab 在输入框之间切换：项目名称按 Tab 到项目提示词（silky-bug.md 第 7 条）
#[test]
fn tab_moves_between_fields() {
    let t = Test::new((520.0, 640.0));
    t.world(|w, _| w.studio.add_project(&mut w.store));
    t.open(Tab::Projects);
    t.focus_edit(t.read(|s| s.name.id()));
    t.key("tab");
    t.typed("甲");
    t.run(200);
    assert!(t.read(|s| s.body.text.contains('甲')), "Tab 后字落在项目提示词里");
    assert!(t.read(|s| !s.name.text.contains('甲')), "名称没被改");
    t.close();
}

/// 预设页：新建预设带着 SillyTavern 的默认条目，加条目、改内容、开关都写进设置；技能页新建、改名
#[test]
fn presets_and_skills_pages_edit_the_settings() {
    // 默认预设有 12 个条目：窗口要高到条目下面的按钮也在里面
    let t = Test::new((520.0, 2400.0));
    t.open(Tab::Presets);
    assert!(t.click_text("新建预设"), "页上没有“新建预设”");
    t.run(300);
    let (pid, n) = t.world(|w, _| w.store.settings.presets.first().map(|p| (p.id, p.entries.len())).unwrap());
    assert_eq!(n, 12);
    t.world(|w, _| Studio::use_preset(pid, &mut w.store));
    assert_eq!(t.world(|w, _| w.store.settings.active_preset), pid);
    t.run(600);
    let first = t.read(|s| s.entry);
    assert!(t.click_text("添加条目"), "页上没有“添加条目”");
    t.run(1500);
    let entry = t.read(|s| s.entry);
    assert_ne!(entry, first, "点了没有加条目");
    let added = t.world(|w, _| w.store.settings.presets[0].entries.iter().find(|e| e.id == entry).map(|e| (e.marker, e.on)));
    assert_eq!(added, Some((false, true)), "加的是开着的普通条目");
    t.focus_edit(t.read(|s| s.body.id()));
    t.typed("规则");
    t.run(200);
    let content = t.world(|w, _| w.store.settings.presets[0].entries.iter().find(|e| e.id == entry).map(|e| e.content.clone()));
    assert_eq!(content.as_deref(), Some("规则"));
    t.world(|w, _| w.studio.move_entry(true, &mut w.store));
    let at = t.world(|w, _| w.store.settings.presets[0].entries.iter().position(|e| e.id == entry));
    assert_eq!(at, Some(0), "新条目加在第一条后面，上移一位到最前");
    t.close();

    t.open(Tab::Skills);
    assert!(t.click_text("新建技能"), "页上没有“新建技能”");
    t.run(300);
    t.focus_edit(t.read(|s| s.desc.id()));
    t.typed("写周报");
    t.run(200);
    assert_eq!(t.world(|w, _| w.store.settings.skills.first().map(|k| k.description.clone())).as_deref(), Some("写周报"));
    t.close();
}
