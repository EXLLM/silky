//! 工作台的三页：正则脚本（兼容 SillyTavern）、用量统计、备份与还原。页面与它们的动作都在这里，
//! 样式与小部件用 parts.rs 的，输入框的写回走 state.rs 的 commit

use std::path::{Path, PathBuf};

use silky_flat::*;
use silky_flat::{col, row, ty, Edit, Skin, Type};

use super::parts::*;
use super::{single, Studio, Tab};
use crate::data::store::{ModelPrice, RegexScript, Settings, Store};
use crate::data::usage::{self, Sum};
use crate::data::{backup, outfile, regex_io};
use crate::i18n::{tr, trf};
use crate::view::widgets::ink::*;
use crate::view::widgets::kit::{Act, Kit, FILL, PLAIN};
use crate::view::World;

static BUTTON_ROW: Skin = row().wrap().gap(8.0);
static LINE_ROW: Skin = row().center().gap(10.0).min_h(28.0);
static PRICE_ROW: Skin = row().center().gap(8.0);
static PRICE_MODEL: Skin = col().grow().min_w(0.0);
static PRICE_NUM: Skin = col().w(84.0);
static STAT_NAME: Type = ty(13.0, TEXT).ellipsis();
static STAT_NUM: Type = ty(12.0, MUTED);
static BIG: Type = ty(20.0, TEXT).semibold();
static RESULT: Type = ty(12.5, TEXT).line(19.0);
static NUMBERS: Skin = col().gap(4.0);
static DEPTHS: Skin = row().gap(10.0);
static DEPTH: Skin = col().w(140.0).gap(6.0);

/// 用量统计看哪一段：今天、近 7 天、近 30 天、全部
const RANGES: [(&str, u32); 4] = [(crate::i18n::t("今天"), 0), (crate::i18n::t("近 7 天"), 6), (crate::i18n::t("近 30 天"), 29), (crate::i18n::t("全部"), u32::MAX)];
/// 按对话列出的最多几行
const MAX_CONV_ROWS: usize = 30;

/// 1234 → 1.2K，1234567 → 1.23M
pub(super) fn tokens(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{:.1}K", n as f64 / 1e3),
        _ => format!("{:.2}M", n as f64 / 1e6),
    }
}

fn money(st: &Settings, v: f64) -> String {
    let c = if st.currency.trim().is_empty() { "$" } else { st.currency.trim() };
    if v > 0.0 && v < 0.01 { format!("<{c}0.01") } else { format!("{c}{v:.2}") }
}

fn cost_of<K>(st: &Settings, s: &Sum<K>) -> String {
    match (s.cost > 0.0, s.priced_all) {
        (_, true) => money(st, s.cost),
        (true, false) => trf("{}（部分模型没设价格）", &[&money(st, s.cost)]),
        (false, false) => tr("没设价格").to_owned(),
    }
}

fn figures(r: &usage::UsageRow) -> String {
    let mut out = trf("{} 次 · 输入 {} · 输出 {}", &[&r.requests, &tokens(r.input), &tokens(r.output)]);
    if r.cached > 0 {
        out.push_str(&trf(" · 缓存 {}", &[&tokens(r.cached)]));
    }
    if r.guessed > 0 {
        out.push_str(&trf(" · {} 次是估的", &[&r.guessed]));
    }
    out
}

// —— 正则脚本 ——

fn pick_regex(w: &mut World, id: u64, _: &mut Fx<World>) {
    w.studio.pick_item(|t| t.regex = id, &w.store);
}

fn with_regex(st: &mut Settings, id: u64, f: impl FnOnce(&mut RegexScript)) {
    if let Some(r) = st.regex.iter_mut().find(|r| r.id == id) {
        f(r);
    }
}

pub(super) fn regex(w: &World, kit: &Kit, ui: &mut Ui<World>) {
    let s = &w.studio;
    let st = &w.store.settings;
    let items: Vec<(u64, String)> = st.regex.iter().map(|r| (r.id, if r.off { trf("{} · 关", &[&r.name]) } else { r.name.clone() })).collect();
    card(kit, ui, 0, |ui| {
        title(ui, tr("正则脚本"));
        hint(ui, tr("兼容 SillyTavern 的正则脚本：按顺序把匹配到的文字换掉。存下的原文不改，只改显示出来的 AI 回复、发给 AI 的消息。导入导出的是 SillyTavern 的 JSON，角色卡里带的脚本也能导入"));
        item_chips(kit, ui, &items, s.regex, pick_regex, tr("新建脚本"), |w, _| w.studio.add_regex(&mut w.store));
        ui.node(&BUTTON_ROW, 1, |ui| {
            act_pill(kit, ui, s, "regex-import", tr("导入脚本"), tr("正在打开…"), tr("已打开"), |w, fx| Studio::act(w, "regex-import", fx, |w, fx| w.studio.import_regex(fx)));
            if st.regex.iter().any(|r| r.id == s.regex) {
                act_pill(kit, ui, s, "regex-export", tr("导出这条"), tr("正在导出…"), tr("已导出"), |w, fx| {
                    Studio::act(w, "regex-export", fx, |w, fx| w.studio.export_regex(false, &w.store, fx))
                    },
                );
            }
            if st.regex.len() > 1 {
                act_pill(kit, ui, s, "regex-export-all", tr("全部导出"), tr("正在导出…"), tr("已导出"), |w, fx| {
                    Studio::act(w, "regex-export-all", fx, |w, fx| w.studio.export_regex(true, &w.store, fx))
                    },
                );
            }
        });
        if let Some(t) = &s.preset_note {
            live(ui, t, false);
        }
    });
    let Some(r) = st.regex.iter().find(|r| r.id == s.regex) else { return;
    };
    let id = r.id;
    let (user, ai, off, display_only, prompt_only, bound) = (r.user, r.ai, r.off, r.display_only, r.prompt_only, r.character);
    let error = crate::text::regex_script::compile(&r.find).err().filter(|_| !r.find.trim().is_empty());
    let tried = crate::text::regex_script::try_on(r, &s.sample.text);
    card(kit, ui, 1, |ui| {
        labeled(ui, tr("名称"), |ui| kit.field(ui, 0, &s.name, tr("名称"), |w: &mut World| Some(&mut w.studio.name), commit_on));
        labeled(ui, tr("查找（/正则/标志，g 换所有处、i 不分大小写、s 让 . 也匹配换行）"), |ui| {
            kit.field(ui, 0, &s.find, "/<status>[\\s\\S]*?<\\/status>/g", |w: &mut World| Some(&mut w.studio.find), commit_on)
        });
        if let Some(e) = &error {
            live(ui, e, true);
        }
        labeled(ui, tr("替换为（$1 是第一组，{{match}} 是匹配到的整段，{{user}}、{{char}} 换成名字；留空就是删掉）"), |ui| {
            area(ui, &s.body, tr("留空：删掉匹配到的文字"), false, |w: &mut World| Some(&mut w.studio.body), &s.body_scroll, commit_on)
        });
        labeled(ui, tr("填进 {{match}} 之前先去掉的文字（一行一个）"), |ui| {
            area(ui, &s.trim, "", false, |w: &mut World| Some(&mut w.studio.trim), &s.trim_scroll, commit_on)
        });
        kit.switch_row(ui, 1, tr("套用在 AI 的回复上"), "", ai, move |w, _| {
            Studio::update(&mut w.store, move |st| with_regex(st, id, |r| r.ai = !r.ai))
        });
        kit.switch_row(ui, 2, tr("套用在我的消息上"), tr("只改发给 AI 的那一遍：自己的消息照原样显示"), user, move |w, _| Studio::update(&mut w.store, move |st| with_regex(st, id, |r| r.user = !r.user)),
        );
        labeled(ui, tr("改哪里"), |ui| {
            let now = match (display_only, prompt_only) {
                (true, _) => 1,
                (_, true) => 2,
                _ => 0,
            };
            chip_row(kit, ui, Some(now), |ui| {
                for (i, label) in [tr("显示与发送都改"), tr("只改显示"), tr("只改发给 AI 的")].into_iter().enumerate() {
                    kit.chip(ui, i as u64, label, i == now, move |w, _| {
                        Studio::update(&mut w.store, move |st| with_regex(st, id, |r| (r.display_only, r.prompt_only) = (i == 1, i == 2)))
                    });
                }
            });
        });
        ui.node(&DEPTHS, 6, |ui| {
            ui.node(&DEPTH, 0, |ui| {
                labeled(ui, tr("最小深度"), |ui| {
                    kit.field(ui, 0, &s.min_depth, tr("不限"), |w: &mut World| Some(&mut w.studio.min_depth), commit_on)
                })
            });
            ui.node(&DEPTH, 1, |ui| {
                labeled(ui, tr("最大深度"), |ui| {
                    kit.field(ui, 0, &s.max_depth, tr("不限"), |w: &mut World| Some(&mut w.studio.max_depth), commit_on)
                })
            });
        });
        hint(ui, tr("深度：这条消息后面还有几条，0 是最后一条。只管发给 AI 的那一遍，显示时不看深度"));
        let who = st.character(st.current_character).map(|c| c.name.trim().to_owned()).filter(|n| !n.is_empty());
        let bound_name = st.character(bound).map(|c| c.name.clone()).unwrap_or_default();
        let note = if bound != 0 { trf("只在和 {} 的对话里用", &[&bound_name]) } else { tr("所有对话都用").to_owned() };
        if bound != 0 || who.is_some() {
            let current = st.current_character;
            kit.switch_row(ui, 7, tr("只用于一个角色"), &note, bound != 0, move |w, _| {
                Studio::update(&mut w.store, move |st| with_regex(st, id, |r| r.character = if r.character == 0 { current } else { 0 }))
                },
            );
        }
        kit.switch_row(ui, 8, tr("启用"), "", !off, move |w, _| {
            Studio::update(&mut w.store, move |st| with_regex(st, id, |r| r.off = !r.off))
        });
        ui.node(&BUTTON_ROW, 9, |ui| {
            pill(kit, ui, 1, tr("上移"), Act::Idle, |w, _| w.studio.move_regex(true, &mut w.store));
            pill(kit, ui, 2, tr("下移"), Act::Idle, |w, _| w.studio.move_regex(false, &mut w.store));
            act_pill(kit, ui, s, &format!("regex-delete-{id}"), tr("删除"), tr("正在删除…"), tr("已删除"), move |w, fx| {
                Studio::act(w, format!("regex-delete-{id}"), fx, move |w, _| w.studio.delete_regex(id, &mut w.store));
            });
        });
    });
    card(kit, ui, 2, |ui| {
        title(ui, tr("试一试"));
        area(ui, &s.sample, tr("贴一段文字，下面显示换完的样子"), false, |w: &mut World| Some(&mut w.studio.sample), &s.sample_scroll, |ui| ui.on_change(|_, _| {}));
        match tried {
            Ok(t) if !s.sample.text.is_empty() => {
                let same = t == s.sample.text;
                ui.text(&PLAIN, &RESULT, if t.is_empty() { tr("（换完什么都不剩）") } else { &t });
                if same {
                    hint(ui, tr("没有匹配到"));
                }
            }
            Ok(_) => {}
            Err(e) => live(ui, &e, true),
        }
    });
}

impl Studio {
    pub(super) fn add_regex(&mut self, store: &mut Store) {
        let id = Self::next_id(store);
        Self::update(store, |s| {
            s.regex.push(RegexScript { id, name: trf("脚本 {}", &[&(s.regex.len() + 1)]), ai: true, ..RegexScript::default() })
        });
        self.mark_born(id);
        self.regex = id;
        self.load_fields(store);
    }

    pub(super) fn delete_regex(&mut self, id: u64, store: &mut Store) {
        Self::update(store, |s| s.regex.retain(|r| r.id != id));
        self.load_fields(store);
    }

    pub(super) fn move_regex(&mut self, up: bool, store: &mut Store) {
        let id = self.regex;
        Self::update(store, |s| {
            let Some(i) = s.regex.iter().position(|r| r.id == id) else { return;
            };
            let j = if up { i.checked_sub(1) } else { Some(i + 1).filter(|&j| j < s.regex.len()) };
            if let Some(j) = j {
                s.regex.swap(i, j);
            }
        });
    }

    /// 输入框改了：写回选中的脚本
    pub(super) fn commit_regex(&mut self, store: &mut Store) {
        let id = self.regex;
        let (name, find, replace) = (self.name.text.clone(), self.find.text.clone(), self.body.text.clone());
        let trim: Vec<String> = self.trim.text.lines().filter(|l| !l.is_empty()).map(str::to_owned).collect();
        let depth = |e: &Edit| e.text.trim().parse::<u32>().ok();
        let (min, max) = (depth(&self.min_depth), depth(&self.max_depth));
        Self::update(store, move |s| {
            with_regex(s, id, |r| (r.name, r.find, r.replace, r.trim, r.min_depth, r.max_depth) = (name, find, replace, trim, min, max))
        });
    }

    pub(super) fn load_regex(&mut self, s: &Settings) -> (String, String) {
        if !s.regex.iter().any(|r| r.id == self.regex) {
            self.regex = s.regex.first().map_or(0, |r| r.id);
        }
        let r = s.regex.iter().find(|r| r.id == self.regex);
        self.find.put(r.map_or("", |r| r.find.as_str()));
        self.trim.put(&r.map_or(String::new(), |r| r.trim.join("\n")));
        let depth = |d: Option<u32>| d.map_or(String::new(), |d| d.to_string());
        self.min_depth.put(&depth(r.and_then(|r| r.min_depth)));
        self.max_depth.put(&depth(r.and_then(|r| r.max_depth)));
        r.map_or_else(Default::default, |r| (r.name.clone(), r.replace.clone()))
    }

    pub(super) fn import_regex(&mut self, fx: &mut Fx<World>) {
        let picked = fx.pick(silky_flat::Pick::Files, tr("选择 SillyTavern 正则脚本或角色卡（JSON、PNG）"));
        let post = fx.post();
        self.preset_task = Some(fx.spawn(async move {
            let Ok(Some(paths)) = picked.await else { return;
            };
            if paths.is_empty() {
                return;
            }
            let res: Vec<Result<Vec<RegexScript>, String>> = post.bg(async move { paths.iter().map(|p| read_regex(p)).collect() }).await;
            post.send(move |w: &mut World, _| {
                let mut scripts = Vec::new();
                let mut first_error = None;
                for r in res {
                    match r {
                        Ok(list) => scripts.extend(list),
                        Err(e) => {
                            first_error.get_or_insert(e);
                        }
                    }
                }
                for script in &mut scripts {
                    script.id = Self::next_id(&mut w.store);
                }
                let ok = scripts.len();
                if let Some(last) = scripts.last() {
                    w.studio.regex = last.id;
                                Self::update(&mut w.store, |s| s.regex.extend(scripts));
                }
                let t = &mut w.studio;
                t.load_fields(&w.store);
                let mut note = if ok > 0 { trf("导入了 {} 条脚本", &[&ok]) } else { String::new() };
                if let Some(e) = first_error {
                    if !note.is_empty() {
                        note.push_str(tr("；"));
                    }
                    note.push_str(&crate::view::settings::services_panel::one_line(&e));
                }
                t.preset_note = Some(note.into());
            });
        }));
    }

    pub(super) fn export_regex(&mut self, all: bool, store: &Store, fx: &mut Fx<World>) {
        let st = &store.settings;
        let list: Vec<&RegexScript> = if all { st.regex.iter().collect() } else { st.regex.iter().filter(|r| r.id == self.regex).collect() };
        let Some(first) = list.first() else { return };
        let stem = if all { "regex-scripts".to_owned() } else { outfile::safe_name(&first.name).unwrap_or_else(|| "regex".to_owned()) };
        let text = regex_io::export(&list);
        let post = fx.post();
        self.preset_task = Some(fx.spawn(async move {
            let note = outfile::save_and_export(&post, format!("{stem}.json"), Ok(text.into_bytes())).await;
            post.send(move |w: &mut World, _| w.studio.preset_note = Some(note.into()));
        }));
    }
}

fn read_regex(path: &PathBuf) -> Result<Vec<RegexScript>, String> {
    let bytes = silky_rig::read_limited(path, crate::data::card_import::MAX_BYTES, tr("脚本文件"))?;
    // PNG 角色卡：先取出卡里的 JSON
    if crate::data::card_import::is_png(&bytes) {
        return regex_io::parse(&crate::data::card_import::card_json(&bytes)?.to_string());
    }
    if bytes.len() as u64 > regex_io::MAX_BYTES {
        return Err(tr("文件太大，不像是正则脚本").into());
    }
    let text = String::from_utf8(bytes).map_err(|_| tr("读不了文件：不是 UTF-8 文字").to_owned())?;
    regex_io::parse(&text)
}

// —— 用量统计 ——

pub(super) fn usage_page(w: &World, kit: &Kit, ui: &mut Ui<World>) {
    let s = &w.studio;
    let st = &w.store.settings;
    let book = usage::snapshot();
    let today = usage::today();
    let since = today.saturating_sub(RANGES[s.usage_range].1.min(today));
    let since = if RANGES[s.usage_range].1 == u32::MAX { 0 } else { since };
    let total = book.total(since, &st.prices);
    card(kit, ui, 0, |ui| {
        title(ui, tr("用量统计"));
        hint(ui, tr("每次请求用了多少 token：接口报了就照记，没报的按字数估。总结、识别附件、裁判、子代理这些不属于哪个对话的，记在“后台请求”下。花了多少钱按下面填的价格算，只是个大概"));
        chip_row(kit, ui, Some(s.usage_range), |ui| {
            for (i, (label, _)) in RANGES.iter().enumerate() {
                kit.chip(ui, i as u64, tr(label), i == s.usage_range, move |w, _| w.studio.usage_range = i);
            }
        });
        // 换了时段：数字连同下面那行一起换过去，数没变也照样动一下
        let tie = s.usage_range as u64;
        ui.node(&NUMBERS, 2, |ui| {
            tied(ui, &BIG, &cost_of(st, &total), tie);
            tied(ui, &STAT_NUM, &figures(&total.total), tie);
        });
    });
    let models = book.sums(since, &st.prices, |r| r.model.clone());
    let tie = s.usage_range as u64;
    card(kit, ui, 1, |ui| {
        title(ui, tr("按模型"));
        if models.is_empty() {
            hint(ui, tr("这段时间还没有用量"));
        }
        for (i, m) in models.iter().enumerate() {
            stat_row(ui, i as u64, &m.key, &figures(&m.total), &cost_of(st, m), tie);
        }
    });
    let convs = book.sums(since, &st.prices, |r| r.conv);
    if !convs.is_empty() {
        card(kit, ui, 2, |ui| {
            title(ui, tr("按对话"));
            for (i, c) in convs.iter().take(MAX_CONV_ROWS).enumerate() {
                let name = match c.key {
                    0 => tr("后台请求").to_owned(),
                    id => w.store.any_title(id).map_or_else(|| tr("已删除的对话").to_owned(), |t| t.to_string()),
                };
                stat_row(ui, i as u64, &name, &figures(&c.total), &cost_of(st, c), tie);
            }
            if convs.len() > MAX_CONV_ROWS {
                hint(ui, &trf("还有 {} 个对话没列出来", &[&(convs.len() - MAX_CONV_ROWS)]));
            }
        });
    }
    card(kit, ui, 3, |ui| {
        title(ui, tr("价格"));
        hint(ui, tr("每百万 token 多少钱。模型名可以只写开头：写 deepseek 就管所有 deepseek- 开头的。命中缓存的价格不填按普通输入算"));
        labeled(ui, tr("币种"), |ui| {
            let signs = ["$", "¥", "€"];
            chip_row(kit, ui, signs.iter().position(|c| st.currency.trim() == *c), |ui| {
                for (i, c) in signs.into_iter().enumerate() {
                    kit.chip(ui, i as u64, c, st.currency.trim() == c, move |w, _| {
                        Studio::update(&mut w.store, move |st| st.currency = c.to_owned())
                    });
                }
            });
        });
        ui.node(&PRICE_ROW, 1, |ui| {
            ui.node(&PRICE_MODEL, 0, |ui| ui.text(&PLAIN, &STAT_NUM, tr("模型")));
            for (k, label) in [tr("输入"), tr("输出"), tr("缓存")].into_iter().enumerate() {
                ui.node(&PRICE_NUM, 1 + k as u64, |ui| ui.text(&PLAIN, &STAT_NUM, label));
            }
            ui.node(&PLAIN, 9, |ui| ui.text(&PLAIN, &STAT_NUM, "    "));
        });
        for (i, row) in s.prices.iter().enumerate() {
            ui.node(&PRICE_ROW, 10 + i as u64, |ui| {
                for (k, e) in row.iter().enumerate() {
                    let skin = if k == 0 { &PRICE_MODEL } else { &PRICE_NUM };
                    let hint = if k == 0 { "deepseek-chat" } else { "0" };
                    ui.node(skin, k as u64, |ui| {
                        kit.field(ui, 0, e, hint, move |w: &mut World| w.studio.prices.get_mut(i).map(|r| &mut r[k]), |ui| ui.on_change(|w, _| w.studio.commit_prices(&mut w.store)))
                    });
                }
                ui.node(&PLAIN, 9, |ui| kit.pill(ui, tr("删除"), Act::Idle, move |w, _| w.studio.drop_price(i, &mut w.store)));
            });
        }
        ui.node(&BUTTON_ROW, 2, |ui| {
            pill(kit, ui, 1, tr("添加价格"), Act::Idle, |w, _| w.studio.add_price(String::new(), &mut w.store));
            let unpriced: Vec<String> = models.iter().filter(|m| usage::price_of(&st.prices, &m.key).is_none()).map(|m| m.key.clone()).collect();
            if !unpriced.is_empty() {
                pill(kit, ui, 2, &trf("给没设价格的 {} 个模型添加", &[&unpriced.len()]), Act::Idle, |w, _| {
                    let book = usage::snapshot();
                    let mut seen: Vec<String> = book.rows.iter().map(|r| r.model.clone()).collect();
                    seen.sort();
                    seen.dedup();
                    for m in seen {
                        if usage::price_of(&w.store.settings.prices, &m).is_none() {
                            w.studio.add_price(m, &mut w.store);
                    }
                }
                    },
                );
            }
        });
    });
    card(kit, ui, 4, |ui| {
        let label = if s.usage_clear_armed { tr("再按一次清空（不能恢复）") } else { tr("清空用量统计") };
        pill(kit, ui, 0, label, if s.usage_clear_armed { Act::Done } else { Act::Idle }, |w, _| {
            let armed = w.studio.usage_clear_armed;
            w.studio.usage_clear_armed = !armed;
            if armed {
                usage::clear();
            }
        });
    });
}

/// 一行合计：名字、次数与 token、花费。tie 是看的哪一段，换了就整行一起换过去
fn stat_row(ui: &mut Ui<World>, key: u64, name: &str, figures: &str, cost: &str, tie: u64) {
    ui.node(&LINE_ROW, key, |ui| {
        ui.node(&FILL, 0, |ui| {
            tied(ui, &STAT_NAME, name, tie);
            tied(ui, &STAT_NUM, figures, tie);
        });
        tied(ui, &STAT_NUM, cost, tie);
    });
}

impl Studio {
    /// 价格的输入框换成设置里的
    pub(super) fn load_prices(&mut self, s: &Settings) {
        let num = |v: f64| {
            if v == 0.0 { String::new() } else { v.to_string() }
        };
        self.prices = s.prices.iter().map(|p| [single(&p.model), single(&num(p.input)), single(&num(p.output)), single(&num(p.cached))]).collect();
    }

    pub(super) fn commit_prices(&mut self, store: &mut Store) {
        let num = |e: &Edit| e.text.trim().parse::<f64>().ok().filter(|v| v.is_finite() && *v >= 0.0).unwrap_or(0.0);
        let prices: Vec<ModelPrice> = self.prices.iter().map(|[m, i, o, c]| ModelPrice { model: m.text.trim().to_owned(), input: num(i), output: num(o), cached: num(c) }).collect();
        Self::update(store, move |s| s.prices = prices);
    }

    fn add_price(&mut self, model: String, store: &mut Store) {
        Self::update(store, move |s| s.prices.push(ModelPrice { model, ..ModelPrice::default() }));
        self.load_prices(&store.settings);
    }

    fn drop_price(&mut self, i: usize, store: &mut Store) {
        Self::update(store, move |s| {
            if i < s.prices.len() {
                s.prices.remove(i);
            }
        });
        self.load_prices(&store.settings);
    }
}

// —— 备份与还原 ——

pub(super) fn backup_page(w: &World, kit: &Kit, ui: &mut Ui<World>) {
    let s = &w.studio;
    card(kit, ui, 0, |ui| {
        title(ui, tr("备份"));
        hint(ui, tr("把对话、全部设置、角色卡、群聊、项目、提示词、预设、世界树、记忆、正则脚本、用量统计，以及头像、背景、人物形象、附件打成一个 .silkybak 文件。换手机、重装之前导出一份。下载的模型不打包。API Key 不会打包，还原时保留本机密钥。MCP 配置等自由文本可能含有凭据，请妥善保管备份"));
        act_pill(kit, ui, s, "backup-export", tr("导出备份"), tr("正在打包…"), tr("已导出"), |w, fx| {
            Studio::act(w, "backup-export", fx, |w, fx| w.studio.export_backup(&w.store, fx))
            },
        );
        if let Some(t) = &s.backup_note {
            live(ui, t, false);
        }
    });
    card(kit, ui, 2, |ui| {
        title(ui, tr("导出当前对话"));
        hint(ui, tr("将当前对话保存为 Markdown 文件。"));
        act_pill(kit, ui, s, "conversation-export", tr("导出 Markdown"), tr("正在导出…"), tr("已导出"), |w, fx| {
            Studio::act(w, "conversation-export", fx, |w, fx| Studio::export_chat(w, fx))
            },
        );
        if let Some(note) = &s.io_note {
            live(ui, note, false);
        }
    });
    card(kit, ui, 1, |ui| {
        title(ui, tr("从备份还原"));
        hint(ui, tr("用备份里的数据换掉现在的全部对话与设置。现在的那份会挪到数据目录的 before-restore 里留底，直到下一次还原"));
        match &s.restore_from {
            None => act_pill(kit, ui, s, "backup-pick", tr("选择备份文件"), tr("正在打开…"), tr("已打开"), |w, fx| Studio::act(w, "backup-pick", fx, |w, fx| w.studio.pick_backup(fx))),
            Some(p) => {
                let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                live(ui, &trf("要用 {} 换掉现在的全部数据吗？", &[&name]), true);
                ui.node(&BUTTON_ROW, 2, |ui| {
                    pill(kit, ui, 1, tr("确定还原"), Act::Idle, |w, fx| Studio::run_restore(w, fx));
                    pill(kit, ui, 2, tr("取消"), Act::Idle, |w, _| w.studio.restore_from = None);
                });
            }
        }
        if let Some(t) = &s.restore_note {
            live(ui, t, false);
        }
    });
}

/// 备份文件名里的日期（UTC）
fn stamp() -> String {
    let (y, m, d) = crate::view::chat::history_panel::civil_from_days((usage::today()) as i64);
    format!("silky-backup-{y}-{m:02}-{d:02}.silkybak")
}

impl Studio {
    fn export_chat(w: &mut World, fx: &mut Fx<World>) {
        w.chat.save_now(&mut w.store);
        let Some(conversation) = w.chat.conv_id.and_then(|id| w.store.get(id)) else {
            w.studio.io_note = Some(tr("当前对话没有消息").into());
            return;
        };
        let mut text = format!("# {}\n", conversation.shown_title());
        for message in &conversation.messages {
            let role = match message.role {
                crate::data::store::StoredRole::User => tr("用户"),
                crate::data::store::StoredRole::Assistant => tr("助手"),
            };
            text.push_str(&format!("\n## {role}\n\n{}\n", message.text));
        }
        let name = format!("{}.md", outfile::safe_name(&conversation.shown_title()).unwrap_or_else(|| "conversation".to_owned()));
        let post = fx.post();
        w.studio.io_task = Some(fx.spawn(async move {
            let note = outfile::save_and_export(&post, name, Ok(text.into_bytes())).await;
            post.send(move |w: &mut World, _| w.studio.io_note = Some(note.into()));
        }));
    }

    fn export_backup(&mut self, store: &Store, fx: &mut Fx<World>) {
        // 排队的写盘先写完：打包的是磁盘上的
        if !store.flush(std::time::Duration::from_secs(5)) || !usage::flush(std::time::Duration::from_secs(5)) {
            self.backup_note = Some(tr("写盘未完成，请检查存储空间后重试").into());
            return;
        }
        let post = fx.post();
        self.backup_task = Some(fx.spawn(async move {
            let packed = post
                .bg(async move {
                    let dir = outfile::save_dir().ok_or(tr("这台设备上没有可用的保存目录"))?;
                    let (f, path) = outfile::create_in(&dir, &stamp())?;
                    match backup::pack(f) {
                        Ok(p) => Ok((path, p)),
                        Err(e) => {
                            let _ = std::fs::remove_file(&path);
                            Err(e)
                        }
                    }
                })
                .await;
            let note = match packed {
                Ok((path, p)) => {
                    let saved = outfile::export_saved(&post, path).await;
                    trf("{} 个文件，{}。{}", &[&p.files, &format_size(p.bytes), &saved])
                }
                Err(e) => trf("备份失败：{}", &[&e]),
            };
            post.send(move |w: &mut World, _| w.studio.backup_note = Some(note.into()));
        }));
    }

    fn pick_backup(&mut self, fx: &mut Fx<World>) {
        let picked = fx.pick(silky_flat::Pick::File, tr("选择备份文件（.silkybak）"));
        let post = fx.post();
        self.backup_task = Some(fx.spawn(async move {
            let Ok(Some(mut paths)) = picked.await else { return;
            };
            let Some(p) = paths.pop() else { return };
            post.send(move |w: &mut World, _| {
                w.studio.restore_note = None;
                w.studio.restore_from = Some(p);
            });
        }));
    }

    /// 还原期间暂停界面事件，避免新写入与替换文件交错。
    fn run_restore(w: &mut World, fx: &mut Fx<World>) {
        let Some(path) = w.studio.restore_from.take() else { return;
        };
        w.chat.new_conversation(&mut w.store, &mut w.avatars, fx);
        if !w.store.flush(std::time::Duration::from_secs(5)) || !usage::flush(std::time::Duration::from_secs(5)) {
            w.studio.restore_note = Some(tr("写盘未完成，请检查存储空间后重试").into());
            return;
        }
        let note = match backup::restore(Path::new(&path)) {
                    Ok(r) => {
                        w.store.read_all();
                        w.chat.new_conversation(&mut w.store, &mut w.avatars, fx);
                        w.chat.refresh_persona(&w.store, &mut w.avatars, fx);
                        w.settings.sync_credentials(&w.store, fx);
                        w.history.scope_changed();
                        w.studio.load_fields(&w.store);
                        trf("已还原，{} 个对话。背景、头像没换过来的话，重新打开一次应用", &[&r.conversations])
                    }
                    Err(e) => trf("还原失败：{}", &[&e]),
                };
                w.studio.restore_note = Some(note.into());
    }
}

fn format_size(b: u64) -> String {
    match b {
        0..1_048_576 => format!("{:.0} KB", b as f64 / 1024.0),
        _ => format!("{:.1} MB", b as f64 / 1_048_576.0),
    }
}

/// 换到这几页时：输入框装进这一页的内容。返回 (名称, 正文) 交给共用的两个框
pub(super) fn load(t: &mut Studio, s: &Settings) -> Option<(String, String)> {
    match t.tab {
        Tab::Regex => Some(t.load_regex(s)),
        Tab::Usage => {
            t.load_prices(s);
            t.usage_clear_armed = false;
            Some(Default::default())
        }
        Tab::Backup => Some(Default::default()),
        _ => None,
    }
}
