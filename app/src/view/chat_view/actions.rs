//! 消息上的操作：代码块的保存与预览、工具栏动作、删除、重试、分支、编辑。

use crate::view::settings::services_panel;

use silky_flat::*;

use crate::data::store::{Store, StoredMsg};
use crate::text::message::{Message, Role};

use crate::i18n::{tr, trf};
use crate::view::chat::msg_actions::{MsgAction, DONE_HOLD, PRESS_HOLD};
use crate::view::widgets::motion::{SaveMark, SaveSlot};

use super::*;
use crate::view::*;

impl ChatView {
    /// 一条回复里第 leaf 片叶子那个代码块：它的文件、代码
    pub(in crate::view) fn code_block(&self, id: u64, leaf: usize) -> Option<(crate::data::outfile::CodeFile, Str)> {
        let md = self.messages.iter().find(|m| m.id == id)?.md_view()?;
        let (lang, code) = md.doc.code_at(leaf)?;
        Some((crate::data::outfile::code_file(lang), code.clone()))
    }

    pub(in crate::view) fn save_block(&mut self, id: u64, leaf: usize, fx: &mut Fx<World>) {
        if let Some((f, code)) = self.code_block(id, leaf) {
            self.save_code(id, leaf, f.name, code, f.base64, fx);
        }
    }

    pub(in crate::view) fn preview_block(&mut self, id: u64, leaf: usize, fx: &mut Fx<World>) {
        let Some((f, code)) = self.code_block(id, leaf) else { return;
        };
        if let Some(kind) = crate::data::outfile::preview_of(&f) {
            self.preview_code(id, leaf, kind, f.name, code, f.base64, fx);
        }
    }

    /// 按着横着滚的表格拖
    pub(in crate::view) fn drag_table(&mut self, id: u64, leaf: usize, d: silky_flat::Drag) {
        let side = self.messages.iter().find(|m| m.id == id).and_then(Message::md_view).and_then(|md| md.sides.borrow().get(&leaf).cloned());
        if let Some(side) = side {
            side.drag(d.at.x, d.phase == silky_flat::DragPhase::Start);
        }
    }

    /// 回复里的一段代码（代码块右上角的“下载”）存成文件，名字按信息串取（见 outfile::code_file）。from 是代码块开头的字节位置。
    /// base64 的内容在后台解开再存
    pub(crate) fn save_code(&mut self, id: u64, from: usize, name: String, code: Str, base64: bool, fx: &mut Fx<World>) {
        let slot = SaveSlot::Code(id, from);
        if !base64 {
            self.save_bytes(id, name, Ok(code.as_bytes().to_vec()), slot, fx);
            return;
        }
        if self.saves.mark(slot) == SaveMark::Busy {
            return;
        }
        let (job, cid) = (fx.bg(async move { crate::data::outfile::code_bytes(&code, true) }), self.id);
        let post = fx.post();
        fx.spawn(async move {
            let bytes = job.await;
            post.send(move |w: &mut World, fx| {
                if let Some(v) = w.chat_by_id_mut(cid) {
                    v.save_bytes(id, name, bytes, slot, fx);
                }
            });
        })
        .detach();
    }

    /// 存进下载目录（手机上交给系统的“下载”）。按钮先换成“保存中…”，存好了换成“已保存”（没存成就是“没存成”，原因写在消息上方），
    /// 过一会儿换回原来的字（见 motion::save_button）
    pub(in crate::view) fn save_bytes(&mut self, id: u64, name: String, bytes: Result<Vec<u8>, String>, slot: SaveSlot, fx: &mut Fx<World>) {
        if self.saves.mark(slot) == SaveMark::Busy {
            return;
        }
        self.saves.set(slot, SaveMark::Busy);
        let (started, cid) = (silky_flat::now(), self.id);
        let post = fx.post();
        fx.spawn(async move {
            let note = crate::data::outfile::save_and_export(&post, name, bytes).await;
            // 存得太快时“保存中…”刚升起就被换掉：等它扫过一遍流光
            services_panel::hold_busy(started).await;
            let ok = note.starts_with(tr("已保存"));
            post.send(move |w: &mut World, _| {
                let Some(v) = w.chat_by_id_mut(cid) else { return };
                v.saves.set(slot, if ok { SaveMark::Saved } else { SaveMark::Failed });
                // 存好了按钮自己会说；没存成的原因按钮上放不下，写在消息上方
                if !ok {
                    v.note_by_id(id, Some(note.into()));
                }
            });
            silky_flat::Timer::after(SAVE_SHOWN).await;
            post.send(move |w: &mut World, _| {
                if let Some(v) = w.chat_by_id_mut(cid) {
                    v.saves.set(slot, SaveMark::Idle);
                }
            });
        })
        .detach();
    }

    /// 代码块右上角的“预览”：网页、SVG、PDF 存一份临时拷贝交给系统的浏览器（见 outfile::write_preview），
    /// base64 的图片交给根视图弹出预览卡片（见 picker.rs）。按钮的字和图标跟着走（见 motion::save_button）
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn preview_code(&mut self, id: u64, from: usize, kind: crate::data::outfile::Preview, name: String, code: Str, base64: bool, fx: &mut Fx<World>) {
        use crate::data::outfile::{code_bytes, write_preview, Preview};
        let slot = SaveSlot::Preview(id, from);
        if self.saves.mark(slot) == SaveMark::Busy {
            return;
        }
        self.saves.set(slot, SaveMark::Busy);
        let (started, cid) = (silky_flat::now(), self.id);
        let dir = crate::data::store::preview_dir();
        let job = fx.bg({
            let name = name.clone();
            async move {
                let bytes = code_bytes(&code, base64)?;
                match kind {
                    Preview::Image => Ok((None, bytes)),
                    Preview::Web => {
                        let dir = dir.ok_or_else(|| tr("这台设备上没有可写的数据目录").to_owned())?;
                        Ok((Some(write_preview(&dir, &name, &bytes, crate::data::store::now_ms())?), Vec::new()))
                    }
                }
            }
        });
        let post = fx.post();
        fx.spawn(async move {
            let r: Result<(Option<std::path::PathBuf>, Vec<u8>), String> = job.await;
            // 写一份临时拷贝只要几毫秒：等“打开中…”完整升起、扫过一遍流光再换成结果
            services_panel::hold_busy(started).await;
            post.send(move |w: &mut World, fx| {
                let Some(v) = w.chat_by_id_mut(cid) else { return;
                };
                let r = match r {
                    Ok((Some(path), _)) if fx.open_file(&path) => Ok(()),
                    Ok((Some(_), _)) => Err(tr("这台设备上打不开，可以保存下来再看").to_owned()),
                    Ok((None, bytes)) => {
                        v.to_root(fx, move |w, fx| w.preview_file(&name, &bytes, fx));
                        Ok(())
                    }
                    Err(e) => Err(e),
                };
                v.saves.set(slot, if r.is_ok() { SaveMark::Saved } else { SaveMark::Failed });
                if let Err(e) = r {
                    v.note_by_id(id, Some(trf("预览失败：{}", &[&e]).into()));
                }
            });
            silky_flat::Timer::after(SAVE_SHOWN).await;
            post.send(move |w: &mut World, _| {
                if let Some(v) = w.chat_by_id_mut(cid) {
                    v.saves.set(slot, SaveMark::Idle);
                }
            });
        })
        .detach();
    }

    /// 某条消息上的操作此刻是否可用
    pub(crate) fn action_enabled(&self, i: usize, a: MsgAction) -> bool {
        let m = &self.messages[i];
        let usable = |m: &Message| !m.error && !m.text.is_empty() && m.collapse.is_none();
        match a {
            // 回复还在流式输出时内容仍在变，不能编辑；错误提示不是对话内容
            MsgAction::Edit => usable(m) && m.done,
            MsgAction::Delete => m.collapse.is_none(),
            // 需要一条（此处或更早的）提问来重新回答
            MsgAction::Retry => m.collapse.is_none() && self.messages[..=i].iter().any(|x| x.role == Role::User && usable(x)),
            MsgAction::Branch => m.collapse.is_none() && (!self.archived.is_empty() || self.messages[..=i].iter().any(usable)),
            // 最后一条发给 AI 的是这条写完了的回复
            MsgAction::Continue => {
                m.role == Role::Assistant && m.done && usable(m) && !m.ghost && !self.busy() && self.messages.iter().rev().find(|x| sent(x)).map(|x| x.id) == Some(m.id)
            }
            MsgAction::Hide => usable(m) && m.done,
            MsgAction::Copy | MsgAction::Select | MsgAction::Speak => usable(m),
            MsgAction::End => self.speaking == Some(m.id) || self.read_paused == Some(m.id),
        }
    }

    /// 点下工具栏上的按钮：别的按钮收起、底带着它滑到紧挨消息的那头、字换成 words[0]（“……中”）扫过流光（见 msg_actions.rs），
    /// 过 PRESS_HOLD 执行，字换回 words[1]（同“测试中… → 测试”），再过 DONE_HOLD 工具栏收起。
    /// 删除、重试、开分支要把这条消息（或整个对话）换走：换回的字露完、收起时才执行，否则字还没换回来消息就没了
    pub(crate) fn press_action(&mut self, id: u64, a: MsgAction, words: [&'static str; 2], fx: &mut Fx<World>) {
        if !self.actions.press_button(id, a, words) {
            return;
        }
        let leaves = matches!(a, MsgAction::Delete | MsgAction::Retry | MsgAction::Branch);
        let (cid, post) = (self.id, fx.post());
        fx.spawn(async move {
            silky_flat::Timer::after(std::time::Duration::from_secs_f32(PRESS_HOLD)).await;
            if !leaves {
                post.send(move |w: &mut World, fx| {
                    if let Some((c, store)) = w.chat_with_store(cid) {
                        c.run_action(id, a, store, fx);
                    }
                });
            }
            silky_flat::Timer::after(std::time::Duration::from_secs_f32(DONE_HOLD)).await;
            post.send(move |w: &mut World, fx| {
                let Some((c, store)) = w.chat_with_store(cid) else { return };
                // 这期间被拽走、换到别的消息了：那边已经在收，不再去收
                let closing = c.actions.pressing(id, a);
                if closing {
                    c.actions.close();
                }
                if !leaves {
                    return;
                }
                // 拿走消息的操作等工具栏收完再做：马上删掉、换掉的话工具栏跟着消息一起没了，看不到收起
                if !closing {
                    c.run_action(id, a, store, fx);
                    return;
                }
                let (wait, post) = (c.actions.closing_for(), fx.post());
                fx.spawn(async move {
                    silky_flat::Timer::after(std::time::Duration::from_secs_f32(wait)).await;
                    post.send(move |w: &mut World, fx| {
                        if let Some((c, store)) = w.chat_with_store(cid) {
                            c.run_action(id, a, store, fx);
                        }
                    });
                })
                .detach();
            });
        })
        .detach();
    }

    /// 执行工具栏上点下的操作（收起由 press_action 管）
    pub(crate) fn run_action(&mut self, id: u64, a: MsgAction, store: &mut Store, fx: &mut Fx<World>) {
        self.action_hover = None;
        let Some(i) = self.index_of(id) else { return };
        if !self.action_enabled(i, a) {
            return;
        }
        match a {
            MsgAction::Edit => {
                self.editing = Some(id);
                let m = &self.messages[i];
                let (text, reply) = (m.text.clone(), m.role == Role::Assistant);
                self.to_root(fx, move |w, fx| w.edit_message(id, &text, reply, fx));
            }
            MsgAction::Delete => self.delete_message(id, store, fx),
            MsgAction::Retry => self.retry(id, store, fx),
            MsgAction::Continue => self.continue_reply(id, store, fx),
            MsgAction::Hide => self.set_ghost(i, !self.messages[i].ghost, store),
            MsgAction::Branch => self.branch(i, store, fx),
            MsgAction::Speak => {
                let text = self.messages[i].plain_text();
                self.to_root(fx, move |w, fx| w.toggle_speak(id, &text, fx));
            }
            MsgAction::Copy => {
                let (text, think, len) = self.messages[i].copy_text();
                fx.set_clipboard_text(text);
                // 被复制的那段逐字变色（单位是那一段叶子的字节）
                let m = &mut self.messages[i];
                m.flash = Some(crate::text::flash::CopyFlash::new(crate::motion::spring::now(), 0, len, FLASH_BYTES_PER_CHAR));
                m.flash_think = think;
            }
            MsgAction::Select => {
                let text = self.messages[i].select_text();
                self.to_root(fx, move |w, fx| w.pick_text(&text, fx));
            }
            MsgAction::End => self.to_root(fx, move |w, _| w.end_reading(id)),
        }
        self.flush_edit_gone(fx);
    }

    pub(in crate::view) fn flush_edit_gone(&mut self, fx: &mut Fx<World>) {
        if std::mem::take(&mut self.edit_gone) {
            self.to_root(fx, |w, _| w.edit_gone());
        }
    }

    /// 最后一条发给 AI 的消息：(编号, 谁说的)
    pub(crate) fn last_sent(&self) -> Option<(u64, Role)> {
        self.messages.iter().rev().find(|m| sent(m)).map(|m| (m.id, m.role))
    }

    /// 对话里从 a 到 b 条（从整个对话的开头数，同 SillyTavern 的消息编号）在列表里的位置；移出列表的较早消息动不了
    fn listed(&self, a: usize, b: usize) -> Vec<usize> {
        let skip = self.archived.len();
        self.messages.iter().enumerate().filter(|(_, m)| usable(m)).map(|(i, _)| i).enumerate().filter(|(k, _)| (a..=b).contains(&(k + skip))).map(|(_, i)| i).collect()
    }

    /// /hide、/unhide：返回改了几条
    pub(crate) fn set_ghosts(&mut self, a: usize, b: usize, on: bool, store: &mut Store) -> usize {
        let at = self.listed(a, b);
        let n = at.iter().filter(|&&i| self.messages[i].ghost != on).count();
        for i in at {
            if self.messages[i].ghost != on {
                self.touch_summary(i);
                self.messages[i].ghost = on;
            }
        }
        self.stale = true;
        self.persist(store);
        n
    }

    /// /cut：删掉这几条，返回删了几条
    pub(crate) fn cut(&mut self, a: usize, b: usize, store: &mut Store, fx: &mut Fx<World>) -> usize {
        let ids: Vec<u64> = self.listed(a, b).into_iter().map(|i| self.messages[i].id).collect();
        for &id in &ids {
            self.delete_message(id, store, fx);
        }
        ids.len()
    }

    /// 隐藏 / 取消隐藏第 i 条消息：留在记录里，不发给 AI
    pub(crate) fn set_ghost(&mut self, i: usize, on: bool, store: &mut Store) {
        if self.messages[i].ghost == on {
            return;
        }
        self.touch_summary(i);
        self.messages[i].ghost = on;
        self.stale = true;
        self.persist(store);
    }

    /// 删除一条消息：往它那一侧滑出去、收起后移除。删的是正在输出的回复时先停下
    pub(in crate::view) fn delete_message(&mut self, id: u64, store: &mut Store, fx: &mut Fx<World>) {
        // 删的是最新的一条：正在等待的 AI 回应的就是它，也不用再等了
        let latest = self.messages.iter().rev().find(|m| usable(m)).map(|m| m.id) == Some(id);
        if self.index_of(id).is_some_and(|i| !self.messages[i].done) || (latest && self.turn.is_some()) {
            self.cancel_stream(store, fx);
        }
        if let Some(i) = self.index_of(id) {
            self.touch_summary(i);
        }
        self.collapse_message(id, self.layout_gen, true);
        self.persist(store);
    }

    /// 重新回答：从这条消息（回复则从它前面最近的提问）往后的内容收起，按此前的上下文重新请求一次
    pub(in crate::view) fn retry(&mut self, id: u64, store: &mut Store, fx: &mut Fx<World>) {
        let Some(i) = self.index_of(id) else { return };
        // 群聊成员说的话：只让 TA 把这一句重说一遍，之后照常往下
        let member = self.messages[i].speaker;
        if member != 0 && self.messages[i].role == Role::Assistant && store.settings.group(self.group).is_some() {
            self.cancel_stream(store, fx);
            let Some(i) = self.index_of(id) else { return };
            self.touch_summary(i);
            self.collapse_from(i);
            self.make_room(1, store, fx);
            self.persist(store);
            self.crew_redo(member, store, fx);
            return;
        }
        let Some(q) = self.messages[..=i]
            .iter()
            .rev()
            .find(|m| m.role == Role::User && !m.error && !m.text.is_empty() && m.collapse.is_none())
            .map(|m| m.id)
        else {
            return;
        };
        // 进行中的回复属于旧的上下文：已收到的部分定稿后一并收起
        self.cancel_stream(store, fx);
        let Some(u) = self.index_of(q) else { return };
        self.messages[u].clear_hidden();
        self.touch_summary(u);
        self.collapse_from(u + 1);
        self.make_room(1, store, fx);
        self.start_reply(store, fx);
    }

    /// 开对话分支：截至这条消息（含更早被移出列表的部分）另存为一个新对话，并切换过去
    pub(in crate::view) fn branch(&mut self, i: usize, store: &mut Store, fx: &mut Fx<World>) {
        let mut msgs: Vec<StoredMsg> = self.archived.iter().cloned().chain(self.messages[..=i].iter().filter_map(|m| stored(m, None))).collect();
        if msgs.is_empty() {
            return;
        }
        // 提醒只响一次：留在原来的对话里
        for m in &mut msgs {
            m.timers.clear();
        }
        let mut meta = self.meta();
        // 分支比总结短：总结里有分支之后的内容
        meta.summary = meta.summary.filter(|s| s.covered <= msgs.len());
        meta.views.retain(|v| v.summary.covered <= msgs.len());
        let id = store.next_id();
        let model = store.settings.model.clone();
        store.save(id, msgs, &model, meta);
        self.to_root(fx, move |w, fx| w.switch_to(id, fx));
    }

    /// 输入框里改好了这条消息：原位换成新内容（以加载动画出现）。改的是提问时，它之后的内容收起、按新提问重新回答
    pub(crate) fn submit_edit(&mut self, id: u64, text: String, store: &mut Store, fx: &mut Fx<World>) {
        self.editing = None;
        let Some(role) = self.index_of(id).filter(|&i| self.messages[i].collapse.is_none()).map(|i| self.messages[i].role) else {
            // 这条消息已经不在了：当作一条新提问发出
            self.send(text, Vec::new(), store, fx);
            return;
        };
        self.cancel_stream(store, fx);
        let Some(i) = self.index_of(id) else {
            self.send(text, Vec::new(), store, fx);
            return;
        };
        self.touch_summary(i);
        let nid = fresh_id();
        let (height, frame) = (self.messages[i].measured.get(), self.messages[i].box_natural.get());
        let message_bytes = store.settings.message_limit.message_bytes();
        let old = std::mem::replace(&mut self.messages[i], Message::restored_with_limit(nid, role, text, message_bytes));
        self.messages[i].surface_enters = false;
        self.messages[i].attachments = old.attachments.clone();
        // 改的是回复：它后面的上下文还在。改的是提问：后文都要重新来
        if role == Role::Assistant {
            (self.messages[i].hidden, self.messages[i].hidden_tags, self.messages[i].timers) = (old.hidden, old.hidden_tags, old.timers);
        }
        // 先按改之前的高度占位：新内容下一帧就量好。否则这一帧落回估计高度，整个列表跳一下再弹回来
        self.messages[i].measured.set(height);
        if role == Role::Assistant {
            self.messages[i].resize_box_from(frame);
            self.active_from = self.active_from.min(i);
        }
        if role == Role::User {
            self.collapse_from(i + 1);
            self.make_room(1, store, fx);
            self.start_reply(store, fx);
        } else {
            self.persist(store);
        }
        self.flush_edit_gone(fx);
    }

    /// 输入框退出了编辑（Esc、点了取消）
    pub(crate) fn end_edit(&mut self) {
        if self.editing.take().is_some() {
            self.cancel_bounce_until = silky_flat::now() + CANCEL_BOUNCE_WINDOW;
        }
    }

    /// 工具栏开着（或正被拽着）
    pub(crate) fn actions_active(&self) -> bool {
        self.actions.active()
    }

    pub(crate) fn close_actions(&mut self) {
        if self.actions.active() {
            self.actions.close();
        }
    }

    /// 按 id 设置回复上方的说明（朗读失败等）
    pub(crate) fn note_by_id(&mut self, id: u64, note: Option<Str>) {
        if let Some(m) = self.messages.iter_mut().find(|m| m.id == id) {
            if m.note != note {
                m.note = note;
            }
        }
    }
}
