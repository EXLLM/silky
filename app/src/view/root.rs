//! 根视图的每一帧（摆放见 shell.rs）与抽屉交互：景深（主界面平移、虚化、遮罩）、左右两个抽屉、焦点与按键路由，
//! 切换对话的整页滑动（page_slide.rs）、对话记录的拖动删除（swipe.rs）与视觉小说页面（vn.rs）

use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use silky_flat::ease::secs;
use silky_flat::*;

use super::chat::history_panel::{CardRoom, HistoryPanel};
use super::chat::input_view::InputView;
use super::shell::{Overlay, PageBg, Panel, Shell};
use super::vn::{BgFrame, VnArea, VnFrame, VnLine};
use super::widgets::depth::{Depth, DrawerCurve};
use super::widgets::drawer::Side;
use super::ChatRoot;
use crate::data::store::{Appearance, BgPage, PageSettings, Surface};
use crate::gpu::{glass_supported, Custom, GlassLook, PageLightDraw};
use crate::i18n::{tr, trf};
use crate::media::audio::SpeakEvent;
use crate::theme::{look, Theme};
use crate::MOBILE;

/// 抽屉宽度上限与占窗口宽度的比例上限
/// 帘幕落到这个程度算铺满了：底下的对话页看不见，天空不用再按对话页算
const VN_COVERS: f32 = 0.999;
const DRAWER_MAX_W: f32 = 400.0;
const DRAWER_MAX_FRAC: f32 = 0.88;
/// 抽屉是一张圆角卡片：离窗口上下边与外侧边留出的距离、圆角半径
pub(super) const DRAWER_INSET: f32 = 10.0;
pub(super) const DRAWER_RADIUS: f32 = 18.0;
/// 背景图上的光影淡入的时长（秒）
const LIGHT_FADE: f32 = 0.8;

/// 窗口中不被系统栏、刘海、软键盘遮挡的区域，换算成四边留白
fn safe_area(pane: &Pane) -> Insets<Px> {
    let visible = pane.visible_rect();
    let viewport = pane.view_size();
    Insets {
        top: visible.top().max(Px(0.0)),
        left: visible.left().max(Px(0.0)),
        right: (viewport.width - visible.right()).max(Px(0.0)),
        bottom: (viewport.height - visible.bottom()).max(Px(0.0)),
    }
}

#[cfg(test)]
thread_local! {
    static ROOT_HOOK_TRACE: std::cell::RefCell<Option<Vec<&'static str>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(super) fn root_hook_trace(enable: bool) -> Vec<&'static str> {
    ROOT_HOOK_TRACE.with(|trace| {
        let mut trace = trace.borrow_mut();
        let previous = trace.take().unwrap_or_default();
        if enable { *trace = Some(Vec::new()); }
        previous
    })
}

#[cfg(test)]
fn trace_root_hook(name: &'static str) {
    ROOT_HOOK_TRACE.with(|trace| {
        if let Some(trace) = trace.borrow_mut().as_mut() { trace.push(name); }
    });
}

impl ChatRoot {
    /// 设置抽屉里点了视觉小说：先收起抽屉
    pub(super) fn open_vn_from_drawer(&mut self, fx: &mut Fx<Self>) {
        self.close_drawers(fx);
        self.open_vn(super::vn::FROM_DRAWER_DELAY, fx);
    }

    /// 打开玻璃页面，焦点给它
    pub(super) fn open_glass(&mut self, fx: &mut Fx<Self>) {
        self.glass_page.open(fx);
        let focus = self.glass_page.focus.clone();
        fx.pane().focus(&focus);
    }

    /// 设置里换了项目：对话列表与聊天页跟着换（见 scope_settings.rs）
    pub(super) fn scope_changed(&mut self, fx: &mut Fx<Self>) {
        self.history.scope_changed();
        self.chat.refresh_persona(&self.store, &mut self.avatars, fx);
    }

    /// 设置里改了 API 配置：先连上
    pub(super) fn credentials_changed(&mut self) {
        let s = self.store.settings.clone();
        self.backend.prewarm(&s);
        self.backend.prewarm_services(&s);
    }

    /// 工作台里换了一套 API 配置：设置面板跟上，重新拉模型列表
    pub(super) fn studio_credentials(&mut self, fx: &mut Fx<Self>) {
        self.settings.sync_credentials(&self.store, fx);
        self.settings.refetch_models(&self.store, fx);
        let s = self.store.settings.clone();
        self.backend.prewarm(&s);
    }

    /// 工作台里用选中的项目、角色开一个新对话
    pub(super) fn studio_new_chat(&mut self, fx: &mut Fx<Self>) {
        self.close_studio(fx);
        self.new_chat(fx);
    }

    /// 工作台里打开一个对话（角色的聊天记录）
    pub(super) fn studio_open(&mut self, id: u64, fx: &mut Fx<Self>) {
        self.close_studio(fx);
        self.history.picked();
        self.switch_to(id, fx);
        self.close_drawers(fx);
    }

    /// 对话抽屉的编辑卡片里删掉一个对话
    pub(super) fn history_delete(&mut self, id: u64, fx: &mut Fx<Self>) {
        self.history.animate_delete(id, &self.store);
        self.history_card_closed(fx);
        self.delete_conversation(id, fx);
    }

    /// 对话抽屉的编辑卡片里改了标题：空的恢复按第一条消息自动取名
    pub(super) fn history_rename(&mut self, id: u64, name: &str, fx: &mut Fx<Self>) {
        self.history_card_closed(fx);
        self.store.rename(id, name);
    }

    /// 收起对话记录的编辑卡片，返回原来有没有
    pub(crate) fn close_history_card(&mut self, fx: &mut Fx<Self>) -> bool {
        let was = self.history.close_card();
        self.history_card_closed(fx);
        was
    }

    /// 编辑卡片收起了：改名框还聚焦着的话把焦点还给抽屉，按键不落进看不见的框里
    fn history_card_closed(&mut self, fx: &mut Fx<Self>) {
        if self.history.renaming(fx.pane()) {
            fx.pane().focus(&self.drawer_focus);
        }
    }

    /// 把这条消息的内容放进输入框编辑。reply：编辑的是回复（可以比输入框的上限长）
    pub(super) fn edit_message(&mut self, id: u64, text: &str, reply: bool, fx: &mut Fx<Self>) {
        self.input.begin_edit(id, text, reply, &self.store);
        if !self.drawers.any_open() {
            fx.pane().focus(&self.focus);
        }
    }

    /// 换成一个保存的用户身份：名字、头像、我的信息一起换（工作台里点了，或者进了锁定了身份的角色的对话）
    pub(crate) fn use_persona(&mut self, id: u64, fx: &mut Fx<Self>) {
        if !self.store.update_settings(|s| s.use_persona(id)) {
            return;
        }
        let path = self.store.settings.profile.user_avatar.clone();
        self.avatars.load(crate::text::message::Role::User, path, fx);
        self.settings.sync_names(&self.store);
        self.studio.reload(&self.store);
    }

    /// 代写写好了：放进输入框（换掉没发出去的内容），对方改改再发
    pub(super) fn put_draft(&mut self, text: &str, fx: &mut Fx<Self>) {
        self.input.put_draft(text);
        if !self.drawers.any_open() {
            fx.pane().focus(&self.focus);
        }
    }

    /// 正在编辑的消息没了（被删除、被重试替换、换了对话）：输入框退出编辑
    pub(super) fn edit_gone(&mut self) {
        self.input.cancel_edit(&mut self.chat, &self.store);
    }

    /// 一条回复写完了（没出错、有内容）：自动朗读，窗口不在前台时发通知
    pub(super) fn replied(&mut self, id: u64, text: &str, fx: &mut Fx<Self>) {
        self.auto_speak(id, text, fx);
        let active = fx.pane().is_active();
        self.notify_reply(text, active);
    }

    /// 选取复制：选中的字放进卡片
    pub(super) fn pick_text(&mut self, text: &str, fx: &mut Fx<Self>) {
        self.picker.open(text);
        self.picker.focus(fx);
    }

    /// 文件预览：网页、PDF 交给浏览器，图片在卡片里看
    pub(super) fn preview_file(&mut self, name: &str, bytes: &[u8], fx: &mut Fx<Self>) {
        self.picker.open_file(name, bytes, fx);
        self.picker.focus(fx);
    }

    /// 选取复制的卡片收起了：焦点还给抽屉或输入框
    pub(super) fn picker_closed(&mut self, fx: &mut Fx<Self>) {
        fx.pane().focus(if self.drawers.any_open() { &self.drawer_focus } else { &self.focus });
    }

    /// 回复写完后自动朗读：视觉小说与普通聊天各有开关（视觉小说默认开，聊天默认关）。新的一条开始时停掉上一条
    pub(super) fn auto_speak(&mut self, id: u64, text: &str, fx: &mut Fx<Self>) {
        let tts = &self.store.settings.tts;
        let on = if self.vn.is_open() { tts.auto_vn } else { tts.auto_chat };
        if !on {
            return;
        }
        self.stop_speaking();
        self.toggle_speak(id, text, fx);
    }

    /// 朗读一条消息；正在朗读它时再点一次就停下，记住读到了哪（读过的字的颜色照常退掉），再点从那里接着读：
    /// 读过的那一段先快速变色到停下的地方，再跟着朗读往后走。“结束阅读”才丢掉进度。失败原因写在那条回复上方
    pub(super) fn toggle_speak(&mut self, id: u64, text: &str, fx: &mut Fx<Self>) {
        if self.speaking.as_ref().is_some_and(|s| s.0 == id) {
            let at = self.chat.read_fraction(id).unwrap_or(0.0);
            self.stop_speaking();
            // 读到最后了就不留：再点从头读
            self.read_resume = (at < 0.98).then_some((id, at));
            self.chat.set_read_paused(self.read_resume.map(|r| r.0));
            return;
        }
        // 接着停下的地方读：从那附近的一个停顿（标点、空白）后面开始，不从半个词中间开始
        let resume = self.read_resume.take().filter(|r| r.0 == id).map_or(0.0, |r| r.1);
        let (base, rest) = resume_point(text, resume);
        self.chat.set_read_paused(None);
        let mut settings = self.store.settings.clone();
        // 当前对话的角色有自己的音色：用它的
        let (_, character, _) = self.chat.scope();
        if let Some(voice) = settings.character(character).map(|c| c.voice.trim().to_owned()).filter(|v| !v.is_empty()) {
            settings.tts.voice = voice;
        }
        let mut speaking = self.backend.speak(&settings, rest);
        let progress = speaking.progress.clone();
        let post = fx.post();
        let task = fx.spawn(async move {
            // 等到结束；音频线程没发 Finished 就退出了（发送端随之关闭）也算结束，否则“停止”按钮会一直留着
            let r = loop {
                match speaking.events.recv().await {
                    Some(SpeakEvent::Finished(r)) => break r,
                    Some(SpeakEvent::Started(_)) => {}
                    None => break Err(tr("音频线程已退出").to_owned()),
                }
            };
            post.send(move |t: &mut ChatRoot, _| {
                if t.speaking.as_ref().is_some_and(|s| s.0 == id) {
                    t.speaking = None;
                    t.chat.set_speaking(None);
                }
                let failed = match &r {
                    Err(e) if e != "已停止" => Some(e),
                    _ => None,
                };
                if let Some(e) = failed {
                    let note: Str = trf("朗读失败：{}", &[&(e.chars().take(80).collect::<String>())]).into();
                    t.chat.note_by_id(id, Some(note));
                }
            });
        });
        self.speaking = Some((id, task));
        let c = &mut self.chat;
        c.note_by_id(id, None);
        c.set_speaking(Some(id));
        // 读到哪亮到哪（与复制同一套变色）
        c.read_along(id, progress, base, rest);
    }

    /// 结束阅读：停下朗读，不留进度
    pub(super) fn end_reading(&mut self, id: u64) {
        if self.speaking.as_ref().is_some_and(|s| s.0 == id) {
            self.stop_speaking();
        }
        if self.read_resume.is_some_and(|r| r.0 == id) {
            self.read_resume = None;
        }
        self.chat.set_read_paused(None);
    }

    /// 对话页与视觉小说的背景图跟着当前对话所在的项目：项目有自己的背景（并且铺在这一页）时换成它，否则是设置里的。
    /// 每帧比一下，变了才重新读入（切对话、选项目、在工作台里导入或清掉项目背景、改设置里的背景都走这里）
    fn sync_project_backdrops(&mut self, fx: &mut Fx<Self>) {
        // 设置里换背景时那一页的图已经直接换成了设置里的（见 bg_settings.rs）：按图此刻实际读的比，不按上次记下的
        let project = self.chat.project;
        let s = &self.store.settings;
        let (chat, vn) = (s.bg_path(project, BgPage::Chat), s.vn_bg_path(project));
        if chat == self.backgrounds[0].path() && vn == self.backdrop.path() {
            return;
        }
        let (chat, vn) = (chat.to_owned(), vn.to_owned());
        if chat != self.backgrounds[0].path() {
            self.backgrounds[0].load(&chat, fx);
        }
        if vn != self.backdrop.path() {
            self.backdrop.load(&vn, fx);
        }
    }

    pub(super) fn stop_speaking(&mut self) {
        if self.speaking.take().is_some() {
            self.backend.stop_speaking();
            self.chat.set_speaking(None);
        }
    }
}

/// 从全文 at 成处接着读：往前找一个停顿（标点、空白，最多退回 RESUME_BACK 个字），从它后面开始。
/// 返回 (实际开始处占全文的比例, 要读的那段)
fn resume_point(text: &str, at: f32) -> (f32, &str) {
    const RESUME_BACK: usize = 16;
    let n = text.chars().count();
    if !(at > 0.0) || n == 0 {
        return (0.0, text);
    }
    let want = ((at.min(1.0) * n as f32) as usize).min(n);
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let pause = |c: char| c.is_whitespace() || "，。！？、；：,.!?;:…".contains(c);
    let start = (want.saturating_sub(RESUME_BACK)..want).rev().find(|&k| pause(chars[k].1)).map_or(want, |k| k + 1);
    let byte = chars.get(start).map_or(text.len(), |c| c.0);
    (start as f32 / n as f32, &text[byte..])
}

impl ChatRoot {
    /// 回复写完的系统通知
    fn notify_reply(&self, text: &str, active: bool) {
        let s = &self.store.settings;
        let n = &s.notify;
        if !n.enabled || (n.background_only && active) {
            return;
        }
        let (_, character, _) = self.chat.scope();
        let title = s.character(character).map(|c| c.name.trim().to_owned()).filter(|n| !n.is_empty()).unwrap_or_else(|| "Silky".to_owned());
        let body = if n.preview { crate::ai::notify::preview(crate::text::markdown::strip_think(text).as_ref()) } else { tr("回复写好了").to_owned() };
        crate::ai::notify::send(&title, &body);
    }

    pub(super) fn open_studio(&mut self, tab: super::settings::studio::Tab, fx: &mut Fx<Self>) {
        self.studio.load_chat(&self.chat.author_note);
        self.studio.open(tab, &self.store, fx);
        let focus = self.studio.focus.clone();
        fx.pane().focus(&focus);
    }

    pub(super) fn close_studio(&mut self, fx: &mut Fx<Self>) {
        self.studio.close();
        fx.pane().focus(if self.drawers.any_open() { &self.drawer_focus } else { &self.focus });
    }

    /// 从玻璃页面返回：焦点还给它底下的抽屉
    pub(super) fn close_glass(&mut self, fx: &mut Fx<Self>) {
        self.glass_page.close();
        fx.pane().focus(if self.drawers.any_open() { &self.drawer_focus } else { &self.focus });
    }

    pub(super) fn open_drawer(&mut self, side: Side, fx: &mut Fx<Self>) {
        let was_open = self.drawers.get(side).is_open();
        if side == Side::Right {
            // 编辑卡片属于对话抽屉：从对话抽屉直接切到设置（Ctrl+D）时一并收起。
            // 否则卡片会留在窗口左侧、浮在设置之外，此时按回车还会保存改名
            self.history.close_card();
        }
        if side == Side::Left && !was_open {
            // 还没显示过的先按收着的样子写一遍，打开时才有入场
            let flat = self.history.flat.clone();
            flat.prime(self);
            self.history.on_open();
        }
        self.drawers.set(side, true);
        // 抽屉持有焦点：聊天输入框失焦，按键与输入法不会写进去
        fx.pane().focus(&self.drawer_focus);
        if side == Side::Right && !was_open {
            self.settings.on_open(&self.store, fx);
        }
    }

    pub(super) fn close_drawers(&mut self, fx: &mut Fx<Self>) {
        if !self.drawers.any_open() {
            return;
        }
        self.history.close_card();
        self.drawers.close_all();
        if MOBILE {
            fx.pane().blur();
        } else {
            fx.pane().focus(&self.focus);
        }
    }

    /// 点在顶栏的哪个按钮上（按上一帧画出的位置）。抽屉开着时遮罩盖着顶栏，点另一侧的按钮直接换过去，
    /// 不必先点空白处收起、再等收起动画走完；收起途中点它（哪怕抽屉还盖在上面）也立刻开合
    /// 抽屉开合途中主界面由显卡平移（见 depth::DrawerCurve），按钮的命中区域按此刻的位置算
    pub(super) fn bar_button_at(&self, p: Point<Px>) -> Option<Side> {
        let dx = self.shell.as_ref().map(|s| s.curve.depth(secs(silky_flat::now()) - s.born).dx)?;
        let p = Point::new(p.x - Px(dx), p.y);
        [Side::Left, Side::Right].into_iter().zip(self.bar_buttons.iter()).find_map(|(side, b)| b.get().filter(|b| b.contains(&p)).map(|_| side))
    }

    pub(super) fn toggle_drawer(&mut self, side: Side, fx: &mut Fx<Self>) {
        if self.drawers.get(side).is_open() {
            self.close_drawers(fx);
        } else {
            self.open_drawer(side, fx);
        }
    }

    pub(super) fn new_chat(&mut self, fx: &mut Fx<Self>) {
        self.push_page(fx);
        self.chat.new_conversation(&mut self.store, &mut self.avatars, fx);
        self.chat.greet(&mut self.store, fx);
        self.close_drawers(fx);
    }

    /// 切换到某个对话（已经是当前对话时什么都不做）：新对话从右侧滑入，把当前页顶出窗口。
    /// 抽屉里点的，抽屉保持打开：可以接着浏览、切换别的对话
    pub(super) fn switch_to(&mut self, id: u64, fx: &mut Fx<Self>) {
        if self.chat.conv_id != Some(id) && self.store.get(id).is_some() {
            self.push_page(fx);
            self.chat.load_conversation(id, &mut self.store, &mut self.avatars, fx);
        }
        self.history.forget_hover();
    }

    /// 切换对话前：把当前页交给整页滑动，新对话随后从右侧滑入、把它顶出窗口。正在编辑的消息属于旧页，输入框退出编辑
    fn push_page(&mut self, fx: &mut Fx<Self>) {
        self.input.cancel_edit(&mut self.chat, &self.store);
        if let Some(old) = self.chat.split_off_page(&mut self.store, fx) {
            self.slide.push(old);
        }
    }

    pub(super) fn delete_conversation(&mut self, id: u64, fx: &mut Fx<Self>) {
        // 先让聊天视图放下这个对话，再删记录。顺序反过来的话，切走时为保住半截回复而做的落盘
        // （见 ChatView::new_conversation）会把刚删掉的对话原样写回去
        if self.chat.conv_id == Some(id) {
            self.chat.discard_conversation(&self.store, &mut self.avatars, fx);
        }
        // 先进回收站，设置的回收站里才彻底删掉（手滑删了还能恢复）
        self.store.trash(id);
    }

    /// 根视图的按键路由，返回 true 是这个键用掉了。自己没处理的键要返回 false：按键还要接着冒泡到输入框，拦下了字就打不进去
    pub(super) fn on_key(&mut self, e: &KeyDown, fx: &mut Fx<Self>) -> bool {
        let ks = &e.chord;
        let cmd = if cfg!(target_os = "macos") { ks.mods.meta } else { ks.mods.ctrl };
        // 选取复制的卡片在最上面
        if self.picker.is_open() {
            if ks.key == "escape" {
                self.picker.close(fx);
            }
            return true;
        }
        // 工作台盖着整个窗口：按键只属于它，Esc 返回，Tab 在输入框之间切换
        if self.studio.visible() {
            // 别的键不截下：打字要经事件落到输入框上
            match ks.key.as_str() {
                "escape" => self.close_studio(fx),
                "tab" => {
                    let flat = self.studio.flat.clone();
                    flat.tab(ks.mods.shift, self, fx);
                }
                _ => return false,
            }
            return true;
        }
        // 玻璃页面盖着整个窗口：按键只属于它，Esc 返回
        if self.glass_page.visible() {
            if ks.key == "escape" {
                self.close_glass(fx);
            }
            return true;
        }
        match ks.key.as_str() {
            // 页面缩放（见 zoom.rs）
            "=" | "+" if cmd => {
                self.zoom.key(1);
                fx.pane().request_frame();
                return true;
            }
            "-" | "_" if cmd => {
                self.zoom.key(-1);
                fx.pane().request_frame();
                return true;
            }
            "0" if cmd => {
                self.zoom.key(0);
                fx.pane().request_frame();
                return true;
            }
            "d" if cmd => {
                self.toggle_drawer(Side::Right, fx);
                return true;
            }
            "n" if cmd && !ks.mods.shift => {
                self.new_chat(fx);
                return true;
            }
            "a" if cmd => {
                self.toggle_drawer(Side::Left, fx);
                return true;
            }
            "j" if cmd => {
                self.toggle_vn(fx);
                return true;
            }
            // 页面自定义开着：Esc 先回到设置
            "escape" if self.drawers.right.is_open() && self.settings.page_open() => {
                self.settings.close_page();
                return true;
            }
            "escape" if !self.drawers.any_open() && self.chat.actions_active() => {
                self.chat.close_actions();
                return true;
            }
            "escape" if self.history.asking() => {
                self.close_history_card(fx);
                return true;
            }
            // 编辑卡片开着：回车在第一页是“编辑”，改标题那一页是“保存”（删除只能点按钮）
            "enter" if self.history.asking() => {
                HistoryPanel::enter(self, fx);
                return true;
            }
            // 在抽屉里的搜索框、改名框里打字：这几个键交给输入框
            "up" | "down" | "enter" if self.drawers.left.is_open() && self.history.typing(fx.pane()) => return false,
            "escape" if self.drawers.any_open() => {
                self.close_drawers(fx);
                return true;
            }
            "tab" if self.drawers.right.is_open() => {
                let flat = self.settings.flat.clone();
                flat.tab(ks.mods.shift, self, fx);
                return true;
            }
            "up" | "down" | "enter" if self.drawers.left.is_open() => {
                self.history.key(ks.key.as_str(), &self.store, fx);
                return true;
            }
            _ => {}
        }
        // 抽屉打开时按键只属于抽屉（输入框已失焦）
        if self.drawers.any_open() {
            return false;
        }
        if InputView::key(self, e, fx) {
            return true;
        }
        // Esc 没有别的用处（退出编辑、停止回复）时先收起右边的改动对照，再退出视觉小说页面
        if ks.key == "escape" && self.diff.is_open() {
            self.diff.close();
            true
        } else if ks.key == "escape" && self.vn.is_open() {
            self.close_vn(fx);
            true
        } else {
            false
        }
    }

    /// 顶栏的配色与按钮的玻璃（拖着的设置按钮也照这个画，见 bar_drag.rs）
    pub(super) fn top_bar_look(&self) -> (Theme, Option<GlassLook>) {
        let theme = crate::theme::current_theme();
        let theme = if crate::theme::chat_on_sky() { theme.on_box(crate::theme::sky_ink(), 1.0) } else { theme };
        (theme, GlassLook::of(&self.store.settings.glass, Surface::TopBar))
    }

    /// 窗口级指针监听：先跟踪按钮，再把事件交给玻璃水面。
    /// 按下与抬起可能在同一帧送来，因此监听始终保留。
    /// 设置按钮的拖动状态在世界里是一格 RefCell：监听在事件路由里立刻改它（随后的点击要看到松手的结果），改过就投递一次空活，让下一帧重写各张表
    /// 窗口级的指针监听：拖着设置按钮时改了世界；在偏振玻璃上转膜的滚轮、扭转用掉了事件
    fn pointer_hook(event: &RawInput, w: &mut ChatRoot, fx: &mut Fx<ChatRoot>) -> Hooked {
        use crate::gpu::fluid::{self, Pointer};
        fn stir(kind: Pointer, at: Point<Px>, pane: &mut Pane, presses: bool) {
            let was = fluid::active();
            if fluid::pointer(kind, at) {
                if was {
                    pane.request_replay();
                } else {
                    pane.redraw_all();
                }
            }
            // 偏振玻璃按出条纹：按下、松开时重画（力在涨、在退时画玻璃的地方自己逐帧重放），拖着时只重放一帧（按的地方挪了）
            if crate::gpu::polar_touch::pointer(kind, at, presses) {
                if kind == Pointer::Move {
                    pane.request_replay();
                } else {
                    pane.redraw_all();
                }
            }
        }
        // 页面缩放：Ctrl（macOS 上 ⌘）+ 滚轮、捏合（见 zoom.rs）。位置换成窗口里的设备像素：缩放时它不跟着变
        let cmd = |m: &Mods| if cfg!(target_os = "macos") { m.meta } else { m.ctrl };
        let device = |p: Point<Px>, pane: &Pane| Point::new(f32::from(p.x) * pane.scale_factor(), f32::from(p.y) * pane.scale_factor());
        match event {
            RawInput::Wheel(e) if cmd(&e.mods) && e.finger.is_none() => {
                let at = device(e.at, fx.pane());
                w.zoom.wheel(e.delta, at);
                fx.pane().request_frame();
                return Hooked::Taken;
            }
            RawInput::Pinch(e) => {
                let at = device(e.at, fx.pane());
                w.zoom.pinch(e.scale, e.phase, at, silky_flat::now());
                fx.pane().request_frame();
                return Hooked::Taken;
            }
            _ => {}
        }
        let mut changed = false;
        let pane = fx.pane();
        let vw = f32::from(pane.view_size().width);
        match event {
            // 没在拖设置按钮时不动它
            RawInput::PointerMove(e) if w.bar_drag.get_mut().tracking() => {
                #[cfg(test)] trace_root_hook("bar move");
                changed = if e.held != Some(Button::Left) {
                    // 窗口外松手时按未落进输入框、回复处理
                    w.bar_drag.get_mut().release(e.at, None, None, vw, silky_flat::now());
                    true
                } else {
                    let (input, stop) = (w.input.frame(), w.chat.stop_frame());
                    w.bar_drag.get_mut().move_to(e.at, input, stop, silky_flat::input_time())
                };
            }
            RawInput::PointerUp(e) if e.button == Button::Left && w.bar_drag.get_mut().tracking() => {
                #[cfg(test)] trace_root_hook("bar up");
                let (input, stop) = (w.input.frame(), w.chat.stop_frame());
                match w.bar_drag.get_mut().release(e.at, input, stop, vw, silky_flat::now()) {
                    super::chat::bar_drag::Release::Merge => w.attach_after_merge(fx),
                    // 丢在正在写的回复上：中断这一轮（连同回复里正在执行的命令），字上的波从它沉进去的地方泛开
                    super::chat::bar_drag::Release::Stop(at) => w.chat.interrupt_at(at, &mut w.store, fx),
                    _ => {}
                }
                changed = true;
            }
            _ => {}
        }
        if !(glass_supported() && w.store.settings.glass.fluid) {
            return Hooked::changed(changed);
        }
        let presses = w.store.settings.glass.presses();
        let pane = fx.pane();
        match event {
            RawInput::PointerMove(e) => {
                #[cfg(test)] trace_root_hook("fluid move");
                stir(Pointer::Move, e.at, pane, presses);
            }
            RawInput::PointerDown(e) if e.button == Button::Left => {
                #[cfg(test)] trace_root_hook("fluid down");
                stir(Pointer::Down, e.at, pane, presses);
            }
            RawInput::PointerUp(e) if e.button == Button::Left => {
                #[cfg(test)] trace_root_hook("fluid up");
                stir(Pointer::Up, e.at, pane, presses);
            }
            // 按住 Alt 在偏振玻璃上滚滚轮：转膜（一格 5°，触控板一个像素 0.2°，往上滚逆时针），这次滚轮不再滚页面
            RawInput::Wheel(e) if e.mods.alt && w.store.settings.glass.enabled && crate::gpu::polar_touch::over(e.at) => {
                let deg = match e.delta {
                    silky_flat::WheelDelta::Lines(l) => l.y * 5.0,
                    silky_flat::WheelDelta::Px(p) => f32::from(p.y) * 0.2,
                };
                w.store.update_section(|st| &mut st.glass, |g| crate::gpu::polar_touch::turn(g, deg));
                return Hooked::Taken;
            }
            // 滚轮不动光标：记下它停在哪，玻璃滑过来时在那里起涟漪
            RawInput::Wheel(e) => {
                #[cfg(test)] trace_root_hook("fluid wheel");
                fluid::aim(e.at);
            }
            // 两根手指、触控板在偏振玻璃上转：膜跟着转（屏幕上逆时针为正，同膜的方位角）
            RawInput::Twist(e) => {
                if crate::gpu::polar_touch::twist(e.at, e.phase) && e.angle != 0.0 {
                    w.store.update_section(|st| &mut st.glass, |g| crate::gpu::polar_touch::turn(g, e.angle.to_degrees()));
                    return Hooked::Taken;
                }
            }
            RawInput::PointerLeave(_) => {
                #[cfg(test)] trace_root_hook("fluid exit");
                fluid::pointer_left();
            }
            _ => {}
        }
        Hooked::changed(changed)
    }

    /// 设置按钮融进了输入框：等它大半融进去，再弹出选文件的对话框
    fn attach_after_merge(&mut self, fx: &mut Fx<Self>) {
        let post = fx.post();
        self.attach_wait = Some(fx.spawn(async move {
            silky_flat::Timer::after(std::time::Duration::from_secs_f32(super::chat::bar_drag::PICK_AFTER)).await;
            post.send(|w: &mut ChatRoot, fx| w.input.pick_attachments(fx));
        }));
    }

    /// 盖在页面最上面的光影。alpha 随帘幕后对白框的入场淡入
    fn page_light(&self, vn: Option<VnFrame>, chat_sky: bool, page: &PageSettings) -> Option<Custom> {
        if !glass_supported() || self.sky.scene().is_none() {
            return None;
        }
        let alpha = match vn {
            // 两页都铺着天空：光影一直在，开关视觉小说时不变
            Some(_) if page.sky_chat && page.sky_vn => 1.0,
            Some(f) if f.p > VN_COVERS && page.sky_vn => f.content,
            // 只有对话页铺天空：帘幕盖过去多少，光影淡掉多少，卷回来时再一点点亮起
            Some(f) if chat_sky => 1.0 - f.p,
            Some(_) => return None,
            None if chat_sky => 1.0,
            None => return None,
        };
        (alpha > 0.002).then(|| Custom::new(Arc::new(PageLightDraw::new(self.sky.clone(), alpha))))
    }

    /// 页面的背景图，按 w×h（逻辑像素）铺满，圆角 radius；还没有图时为 None。换图时是抽屉式的过渡（见 bg_settings::paint_frame）
    fn page_background(&mut self, page: BgPage, w: f32, h: f32, radius: f32, fx: &mut Fx<Self>) -> Option<Rc<PageBg>> {
        let sf = fx.pane().scale_factor();
        let (dw, dh) = ((w * sf).round() as u32, (h * sf).round() as u32);
        let frame = self.backgrounds[page as usize].frame(fx)?;
        if !matches!(frame, BgFrame::Still(_, fade) if fade >= 1.0) {
            fx.pane().request_frame();
        }
        // 背景图的不透明度透出页面底色；对话页的图也算页面，一起透出窗口背后
        let p = look();
        let alpha = p.bg_alpha * if page == BgPage::Chat { p.page_alpha } else { 1.0 };
        let still = matches!(frame, BgFrame::Still(_, fade) if fade >= 1.0);
        let light = self.background_light(page, still, radius * sf, alpha, fx);
        // 视频背景盖在封面上（见 video.rs）：换图途中只有封面在滑，停下来才开始播
        let video = match frame {
            BgFrame::Still(_, fade) => self.backgrounds[page as usize].video(dw, dh, fx).map(|v| (v, alpha * fade)),
            BgFrame::Swap { .. } => None,
        };
        Some(Rc::new(PageBg::Image { frame, radius, alpha, video, light }))
    }

    /// 盖在背景图上的光影（见 bg_light.rs）：图静止下来、深度也估好了才有，从那一刻淡入。
    /// 换图途中没有：新图的深度要重新估，旧图的光影跟着它滑走反而乱
    fn background_light(&mut self, page: BgPage, still: bool, radius: f32, alpha: f32, fx: &mut Fx<Self>) -> Option<Custom> {
        let i = page as usize;
        let mut from = self.light_from.get();
        let path = self.store.settings.bg_path(self.chat.project, page).to_owned();
        let light = self.image_light_look(&path, fx).filter(|_| still);
        let Some((depth, look)) = light else {
            if from[i].take().is_some() {
                self.light_from.set(from);
            }
            return None;
        };
        let start = *from[i].get_or_insert_with(Instant::now);
        self.light_from.set(from);
        let t = (start.elapsed().as_secs_f32() / LIGHT_FADE).min(1.0);
        if t < 1.0 {
            fx.pane().request_frame();
        }
        let fade = t * t * (3.0 - 2.0 * t);
        let draw = crate::gpu::RelightDraw::new(self.relight.clone(), depth, look, radius, fade * alpha);
        Some(Custom::new(Arc::new(draw)))
    }

    /// 静态背景的深度与灯。深度还没好时在后台开始估。
    pub(in crate::view) fn image_light_look(&mut self, path: &str, fx: &mut Fx<Self>) -> Option<(Arc<crate::view::DepthMap>, silky_sky::RelightLook)> {
        let s = &self.store.settings;
        let p = s.page;
        if !p.relight || !silky_flat::renderer::float_targets_supported() {
            return None;
        }
        // 视频背景不打光：深度只能按封面估，画面一动光影就对不上
        if crate::media::video::is_video(std::path::Path::new(path)) {
            return None;
        }
        let look = silky_sky::RelightLook { azimuth: p.relight_azimuth, elevation: p.relight_elevation, warmth: p.relight_warmth, strength: p.relight_strength, shadow: p.relight_shadow };
        let (depth, _) = self.bg_light.depth(path, fx)?;
        Some((depth, look))
    }

    /// 这一帧顺带不可见地画一遍的抽屉。
    /// 设置面板是界面里文字最多的一页：第一次打开要整形几百行、栅格化没见过的字，那一帧十几毫秒，抽屉一动就掉帧。
    /// 启动之后闲下来时按抽屉的尺寸不可见地画它一帧（完全透明），之后打开时用的都是缓存。
    /// 对话抽屉也一样：对话的标题全是这个进程还没画过的字，第一次打开时一次栅格化几百个，抽屉刚要滑出来就卡住几十毫秒
    fn warm(&mut self, now: f64) -> Option<Side> {
        // 打开任一侧时都别把另一侧的首次排版挤进动画帧。
        if self.drawers.left.visible(now) || self.drawers.right.visible(now) {
            self.warm_settings = false;
            self.warm_history = false;
            return None;
        }
        if std::mem::take(&mut self.warm_settings) {
            return Some(Side::Right);
        }
        std::mem::take(&mut self.warm_history).then_some(Side::Left)
    }

    /// 遮罩与两侧面板这一帧的样子，都按完全打开时的（开合的进度见 DrawerCurve）
    fn overlay(&mut self, now: f64, curve: &DrawerCurve, safe: Insets<Px>, w: f32, fx: &mut Fx<Self>) -> Overlay {
        let theme = crate::theme::current_theme();
        let vw = f32::from(fx.pane().view_size().width);
        let full = Depth::full();
        let backdrop = super::widgets::depth::backdrop_blur();
        // 有背景虚化时遮罩的颜色由它画（见 depth::backdrop_draw），遮罩只接点击
        let scrim = if backdrop { Hsl::CLEAR } else { full.scrim() };
        let backdrop = backdrop.then(|| super::widgets::depth::backdrop_draw(&full, fx.pane().scale_factor()));
        let panels = [Side::Left, Side::Right].map(|side| {
            let d = self.drawers.get(side);
            if !d.visible(now) {
                return None;
            }
            // translateX(±100%)：进度为 0 时整张卡片（连同它与窗口边缘的间隙）都在窗口外。按展开的位置排版，滑动交给按时间求值的层
            let (tween, open) = (d.panel_tween(), d.is_open());
            let (dir, span) = (if side == Side::Right { 1.0 } else { -1.0 }, w + DRAWER_INSET);
            let slide = super::widgets::tween::motion(now, tween.end(), move |t| Pose::new(dir * (1.0 - tween.value(t)) * span, 0.0, 1.0));
            let page = if side == Side::Right { BgPage::Settings } else { BgPage::History };
            let panel_h = f32::from(fx.pane().view_size().height - safe.top - safe.bottom) - DRAWER_INSET * 2.0;
            let surface = if side == Side::Right { Surface::SettingsBg } else { Surface::Drawer };
            // 面板里的字按主题的正文颜色：背后的云让它看不清的地方，玻璃局部压光（见 GlassLook::ink）
            // 对话行和背景合并时行就落在抽屉的玻璃上：项目水波涟漪关着时这块也是静的
            let still = side == Side::Left && look().history_blend && !look().history_ripple;
            let glass = GlassLook::of(&self.store.settings.glass, surface).map(|g| g.ink(theme.text).still(still));
            // 有玻璃时垫在玻璃底下，圆角同外框；没有玻璃时铺在面板里，比外框少一道描边
            let radius = if glass.is_some() { DRAWER_RADIUS } else { DRAWER_RADIUS - if look().lines { 1.0 } else { 0.0 } };
            let bg = self.page_background(page, w, panel_h, radius, fx);
            // 背景图不透明，盖住了玻璃和页面之间的遮罩：玻璃透出来的就是图本身，这时再揭遮罩等于把图提亮
            let glass = glass.map(|g| if bg.is_some() { g } else { g.unveil_with(*curve) });
            Some(Panel { open, slide, glass, bg, radius })
        });
        let room = CardRoom { pane: (vw, f32::from(fx.pane().view_size().height)), panel: w + DRAWER_INSET + f32::from(safe.left) };
        self.history.set_room(room);
        let edge = if room.beside() { self.drawers.left.progress(now) * (w + DRAWER_INSET) + f32::from(safe.left) } else { 0.0 };
        Overlay { backdrop, scrim, panels, edge }
    }
}

impl ChatRoot {
    /// 窗口的屏：根表连同每一帧的根准备（见 prepare_frame）与窗口级的指针监听
    pub(crate) fn screen(&self) -> silky_flat::Screen<Self> {
        silky_flat::Screen::new(self.flat.clone()).preparing(Self::prepare_frame).input_hook(Self::pointer_hook)
    }

    /// 根准备：把世界推进到这一帧，定下这一帧的样子（Shell）。根准备只在世界改过、或根自己还要帧时跑。
    /// Shell 只有窗口根的三张表读，每次都让它们重写；交给别的表的（Fed）变了才返回 true，别的表才跟着重写
    /// 页面缩放走一帧（见 zoom.rs）：窗口按此刻的倍数排、字按梯子取，消息列表对准缩放的中心；停下时把倍数存进设置
    fn step_zoom(&mut self, mode: crate::data::store::ZoomMode, fx: &mut Fx<Self>) {
        let pane = fx.pane();
        let dpi = pane.scale_factor() / pane.zoom();
        // 一帧该花多久：刷新间隔，限了帧率时取限的那个（更长的）
        let budget = match self.store.settings.page.frame_limit() {
            silky_flat::FrameLimit::Cap(n) => pane.frame_interval().map(|r| r.max(std::time::Duration::from_secs_f64(1.0 / f64::from(n.max(1))))),
            _ => pane.frame_interval(),
        };
        let z = self.zoom.tick(silky_flat::now(), dpi, mode.resolve(), budget);
        pane.set_zoom(z.zoom);
        pane.set_glyph_zoom(z.glyphs);
        pane.set_snap(z.snap);
        self.chat.zoom_focal = z.focal.map(|p| p.y);
        self.chat.zooming = !matches!(z.glyphs, GlyphZoom::Exact);
        self.chat.zoom_wrap = z.wrap;
        self.input.set_zoom_wrap(z.wrap);
        if z.moving {
            pane.request_frame();
        }
        if z.landed && (self.store.settings.page.zoom - z.zoom).abs() > 1e-3 {
            self.store.update_settings(|st| st.page.zoom = z.zoom);
        }
    }

    fn prepare_frame(&mut self, fx: &mut Fx<Self>) -> bool {
        let refresh = fx.pane().frame_interval();
        self.stats.frame(refresh, fx.pane().frame_chained());
        let page = self.store.settings.page;
        fx.pane().configure_motion_blur(page.motion_blur.then_some(page.motion_blur_params));
        // 先把定下的外观交给平台：换回跟随系统时平台当场重读系统的，下面取到的就是新的
        fx.set_color_scheme(match page.appearance {
            Appearance::System => ColorScheme::System,
            Appearance::Light => ColorScheme::Light,
            Appearance::Dark => ColorScheme::Dark,
        });
        // 配色变了当场换上，没有过渡动画
        crate::theme::set_look(page, crate::theme::resolve_dark(page.appearance));
        silky_flat::set_frame_limit(page.frame_limit());
        self.sync_project_backdrops(fx);
        crate::theme::set_glass(self.store.settings.glass);
        fx.pane().set_background(Srgba::from(Hsl { a: 1.0, ..crate::theme::current_theme().bg }));
        fx.pane().set_transparent(!MOBILE && page.page_alpha < 1.0);
        if self.page_blur.step(&page, silky_flat::now()) {
            fx.pane().request_frame();
        }
        self.tick_hud(fx);
        crate::motion::clock::set_display_refresh(refresh);
        crate::motion::spring::set_third_order(page.spring_order == crate::data::store::SpringOrder::Third);
        silky_flat::spring::set_rebound_feel(page.physics_speed, page.physics_bounce);
        silky_flat::set_accel_carry(page.retarget_curve == crate::data::store::RetargetCurve::Quartic);
        self.step_zoom(page.zoom_mode, fx);
        // 移动端系统栏、刘海与软键盘都以 insets 报告，窗口本身铺满屏幕，内容需自行避让
        let safe = if MOBILE { safe_area(fx.pane()) } else { Insets::default() };

        // 抽屉动画按此刻（这一帧的时刻）求值。开合途中不在这里要帧：面板、条目、主界面的让开与淡出、遮罩
        // 用按进度曲线求值的层（见 DrawerCurve），场景未变时逐帧重放到落定。
        // 还按此刻的进度在 CPU 上画的几处（视觉小说的舞台、删除确认卡片）另外要帧，见 drawers_cpu
        let wall = silky_flat::now();
        let now = self.drawers.now();
        let drawers_moving = self.drawers.animating();

        if self.glass_page.tick(fx) {
            fx.pane().request_frame();
        }
        if self.studio.tick() {
            fx.pane().request_frame();
        }
        let width = f32::from(fx.pane().view_size().width);
        let (glass_page, covered, glass_k) = {
            let p = &self.glass_page;
            (p.visible().then(|| (p.flat.clone(), p.slide(width))), p.covered(), p.progress())
        };
        let (studio, covered, glass_k) = {
            let p = &self.studio;
            (p.visible().then(|| (p.flat.clone(), p.slide(width))), covered || p.covered(), glass_k.max(p.progress()))
        };
        // 玻璃页面像设置抽屉那样滑进来：底下的一切背离它平移、变暗、虚化
        let under_page = Depth::new(0.0, glass_k);

        let depth = Depth::new(self.drawers.left.progress(now), self.drawers.right.progress(now));
        let curve = DrawerCurve { left: self.drawers.left.panel_tween(), right: self.drawers.right.panel_tween(), now };
        self.chat.set_blur(depth.p);
        let glass = self.store.settings.glass;
        self.input.set_glass(glass);
        let right = &self.drawers.right;
        if right.visible(now) {
            // 设置里的条目不跟抽屉的错峰入场，而是滚进视口时各自入场，这里只告知开合
            let open = right.is_open();
            self.settings.set_drawer_open(open);
        }
        if self.drawers.left.visible(now) {
            let (open, current) = (self.drawers.left.is_open(), self.chat.conv_id);
            self.history.sync(open, current);
        }
        let viewport = fx.pane().view_size();
        let main_w = f32::from(viewport.width - safe.left - safe.right).max(1.0);
        // 右边的改动对照：窗口够宽时让出它的宽度，对话那一栏立刻按新的宽度排好（收起时立刻还回来，面板从对话上面滑走）
        let diff = self.diff.seat(wall, main_w);
        let split = diff.as_ref().filter(|d| d.split && self.diff.is_open()).map_or(0.0, |d| d.w + super::chat::diff_view::INSET);
        let main_w = (main_w - split).max(1.0);
        let drawer_w = (f32::from(viewport.width) * DRAWER_MAX_FRAC).min(DRAWER_MAX_W).round();
        // 切换对话的整页滑动：当前页与被顶走的旧页逐帧定位，虚化程度跟随抽屉
        let page_x = self.slide.tick();
        if self.slide.animating() {
            fx.pane().request_frame();
        }
        self.chat.set_slide(page_x);
        let mut ghost_x = Vec::new();
        let ghosts: Vec<_> = self
            .slide
            .ghosts_mut()
            .map(|(g, x)| {
                ghost_x.push((g.id, x));
                g.set_slide(x);
                g.set_blur(depth.p);
                g.set_width(main_w);
                (g.id, g.table(fx))
            })
            .collect();
        let overlay_visible = self.drawers.left.visible(now) || self.drawers.right.visible(now);
        let warm = self.warm(now);

        // 视觉小说页面：帘幕在消息区与输入框底下各画一片，拼成一整面；主界面让开的系统栏由垫在底下的那一面盖住
        self.vn_hold(fx);
        let vn = self.vn.frame(fx.pane());
        // 天空：这一帧要不要画，看它铺在哪些页面上，以及那个页面这一刻露不露出来
        let vn_full = vn.is_some_and(|f| f.p > VN_COVERS);
        let sky = ((page.sky_vn && vn.is_some()) || (page.sky_chat && !vn_full), self.store.settings.glass.sees_sky_polarization() && (MOBILE || page.page_alpha >= 1.0));
        self.sky.set(&page, sky.0);
        // 天空另外算偏振：界面上有偏振玻璃、贴着膜、开着“看天空、水面的偏振”，窗口不透明（偏振模式下窗口的 alpha 另作他用，见 gpu/sky.rs 的 SkyPolar）
        self.sky.set_polar(sky.1);
        let chat_sky = page.sky_chat && !vn_full && self.sky.scene().is_some();
        // 对话页的背景图：不随主界面平移、不随切换对话滑动，垫在最底下。天空盖过背景图
        let chat_bg = if chat_sky {
            Some(Rc::new(PageBg::Sky(self.sky.background(), page.bg_alpha * page.page_alpha)))
        } else {
            self.page_background(BgPage::Chat, f32::from(viewport.width), f32::from(viewport.height), 0.0, fx)
        };
        // 页面背景直接模糊（页面自定义 → 模糊）：只在真有背景图时才需要
        let chat_blur = chat_bg.as_ref().and_then(|_| self.page_blur.background(fx.pane().scale_factor()));
        super::widgets::depth::set_stage(vn.is_some(), chat_bg.is_some());
        // 抽屉开着或正在开合、输入框整个随之淡出淡入（见下面输入框的层）。淡不淡、虚化多少看这一页的模糊设置，要在定下这一帧的舞台之后算
        let input_cover = (super::widgets::depth::text_fade(1.0) > 0.0 && (self.drawers.any_open() || drawers_moving)).then(|| super::widgets::depth::text_fade(depth.p));
        self.input.set_blur(depth.p);
        self.input.set_covered(input_cover);
        let main_h = f32::from(viewport.height - safe.top - safe.bottom).max(1.0);
        let vn_area = VnArea::new(viewport, safe, main_h);
        let input_vn = vn.map_or(0.0, |f| f.input_cover(vn_area.curtain(f), main_h, self.vn.input_h()));
        // 浅色外观的状态栏图标平时用深色；深色外观，或帘幕盖到状态栏后底色是黑的或背景图，换成浅色
        let status_light = crate::theme::current_theme().dark || (vn.is_some_and(|f| vn_area.curtain(f) > 0.0) && !covered);
        if MOBILE && Some(status_light) != self.status_light {
            self.status_light = Some(status_light);
            use silky_flat::platform::{set_status_bar_style, StatusBarStyle};
            set_status_bar_style(if status_light { StatusBarStyle::LightContent } else { StatusBarStyle::DarkContent });
        }
        // 输入框往上拉伸成对白框，显示对话里最新的一句（见 vn_box.rs）
        let line = self.vn_dialogue_line(vn);
        let open = vn.map_or(0.0, |f| f.content);
        let window_h = f32::from(viewport.height);
        let line_key = line.as_ref().map(VnLine::key);
        self.input.set_vn(input_vn, open, line, window_h);
        // 舞台上的人物：两片帘幕各画一份，按同一套坐标拼起来（见 vn_cast.rs）。
        // 主界面平移时空出的一条与让开的系统栏由垫在底下的整面帘幕补上（见 Stage::stage）
        let scenery = vn.and_then(|_| self.vn_scenery(f32::from(viewport.width), window_h, fx));
        let cast = self.vn_cast(vn, main_w, main_h, scenery.as_ref().and_then(super::vn::Scenery::lighting), fx);
        let settings_open = self.drawers.right.progress(now);
        let stage = vn.map(|f| self.vn_stage(f, vn_area, &depth, settings_open, cast, scenery));
        // 页面上的光影：天空铺满这一页之后才有，画面和天空要对得上（帘幕落下时背景图还在视差里）
        let page_light = self.page_light(vn, chat_sky, &page);
        // 天空在动而别的都没动时，窗口隔一小段重放一帧；森林背景有 3D 相机连续移动，逐帧重放保证顺滑
        if self.sky.animating() && !self.cast_live {
            if self.sky.scene() == Some(silky_sky::Scene::Forest) {
                fx.pane().replay_frames(|_| true);
            } else {
                fx.pane().replay_frames_every(crate::gpu::sky_replay_every(self.sky.scene()), |_| true);
            }
        }
        let vn_push = vn.map_or(0.0, |f| f.push());
        let chat_h = self.vn.chat_height(vn);
        super::chat::render::follow_input(chat_h.is_none().then_some(&self.input.flat));
        // 抽屉滑进来时把消息列表顶开：列表跟着抽屉的边走，总位移就是抽屉的宽度（主界面已经平移的那一段扣掉）。
        // 不改列表的宽度，动画期间不重新分行；顶栏、输入框不动。视觉小说页面上看不到消息，不用顶
        // 文字与气泡、对话框随抽屉一起淡出（见 depth::text_fade），与顶开一起交给按进度求值的层
        let room = drawer_w + DRAWER_INSET;
        let push = look().drawer_push && vn.is_none();
        let chat_layer = curve.motion(move |l, r| {
            let d = Depth::new(l, r);
            let shove = if push { (l - r).clamp(-1.0, 1.0) * room - d.dx } else { 0.0 };
            Pose::new(shove, 0.0, 1.0 - super::widgets::depth::text_fade(d.p))
        });
        // 表的句柄跟着聊天页走，换页（split_off_page）由根自己发起
        self.chat.set_width(main_w);
        let chat = self.chat.table(fx);
        if drawers_moving {
            if vn.is_some() || self.history.cards_shown() {
                fx.pane().request_frame();
            } else {
                // 搭抽屉动画的最后一帧更新根：拆掉已收起的面板和遮罩的命中区域。
                let remaining = curve.left.end().max(curve.right.end()) - now;
                if remaining > 0.0 {
                    fx.pane().on_each_frame(move |_, _| silky_flat::now().saturating_duration_since(wall).as_secs_f64() < remaining);
                }
            }
        }

        // 设置按钮拖进输入框：顶栏上那一格、拖着走的那一块、输入框的辉光（见 bar_drag.rs）
        if self.bar_drag.get_mut().step(wall) {
            fx.pane().request_frame();
        }
        let (bar_slot, drop_hint, bar_blue) = {
            let drag = self.bar_drag.get_mut();
            (drag.slot(wall), drag.drop_hint(wall), drag.icon_blue(wall))
        };
        self.input.set_drop(drop_hint);
        // 输入框周围的模糊：视觉小说页面与对话页共用这一套，开关页面时不会一下子变清（对白框底下的舞台照样模糊）
        let scale = fx.pane().scale_factor();
        let mist = super::widgets::depth::input_mist(scale);
        let msg_mist = super::widgets::depth::message_mist(scale);
        let overlay = overlay_visible.then(|| self.overlay(now, &curve, safe, drawer_w, fx));
        let fed = Fed {
            depth: depth.p,
            input_cover,
            drop: drop_hint,
            vn: (vn.is_some(), input_vn, open, line_key, window_h),
            main_w,
            page_x,
            ghosts: ghost_x,
            drawers: (self.drawers.left.is_open(), self.drawers.right.is_open(), self.chat.conv_id),
            room: (f32::from(viewport.width), window_h, drawer_w + f32::from(safe.left)),
            stage: chat_bg.is_some(),
            sky,
            zoom_wrap: self.chat.zoom_wrap,
        };
        let fed_changed = fed != self.fed;
        self.fed = fed;
        for flat in [&self.flat, &self.bar_flat, &self.vn_flat] {
            flat.rewrite();
        }
        self.shell = Some(Shell {
            wall,
            born: secs(wall),
            scale,
            safe,
            curve,
            under: under_page,
            covered,
            glass_page,
            studio,
            chat_bg,
            chat_blur,
            stage,
            page_light,
            ghosts,
            chat,
            chat_layer,
            chat_h,
            push: vn_push,
            slot: bar_slot,
            blue: bar_blue,
            mist,
            msg_mist,
            drawer_w,
            warm,
            overlay,
            diff,
            split,
        });
        fed_changed
    }
}

/// 根准备交给别的表的（各自的 set_*、sync，舞台、天空的开关）：比上一次变了，别的表才照新的写。
/// 只有窗口根的三张表读的（Shell）不在这里，它们每次根准备之后都重写。设置、主题这些由处理器改的，处理器改的时候世界就算改过了
#[derive(PartialEq, Default)]
pub(super) struct Fed {
    /// 抽屉开到几分（消息、输入框、旧页的虚化）
    depth: f32,
    input_cover: Option<f32>,
    /// 设置按钮拖到输入框上方时输入框的辉光
    drop: f32,
    /// 有没有视觉小说页面、帘幕盖住输入框几分、对白框拉开几分、对白框里是哪一句、窗口多高
    vn: (bool, f32, f32, Option<(u64, usize, bool, bool)>, f32),
    main_w: f32,
    /// 切换对话的整页滑动：当前页、被顶走的旧页
    page_x: f32,
    ghosts: Vec<(u64, f32)>,
    /// 两侧抽屉开没开、当前是哪个对话
    drawers: (bool, bool, Option<u64>),
    /// 删除确认卡片能用的地方：窗口宽、高，抽屉占的宽
    room: (f32, f32, f32),
    /// 对话页有没有背景图（见 depth::set_stage）
    stage: bool,
    /// 天空铺不铺、算不算偏振
    sky: (bool, bool),
    /// 页面缩放途中按几成宽分行（对白框里的输入跟着换）
    zoom_wrap: Option<f32>,
}

#[cfg(test)]
#[path = "root_unit_test.rs"]
mod resume_tests;
