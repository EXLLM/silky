//! 与聊天页的接线：ChatView 上的视觉小说入口，ChatRoot 上的按钮、设置抽屉与帘幕的收放。

use std::sync::Arc;

use silky_flat::*;

use crate::ai::stage::{Focus, StageTag, TagKind};
use crate::data::store::{VnCharacter, VnFocus};
use crate::gpu::{ActorLighting, Custom, RelightDraw, SkyHost};
use crate::text::message::Role;
use crate::theme::look;
use crate::util::smootherstep;
use crate::view::vn::vn_cast::Sprite;
use crate::view::widgets::depth::{veil, Depth};
use crate::view::{ChatRoot, ChatView, World};

use super::*;

impl ChatView {
    /// 最新一条（不算正在收起的）消息，作为对白框里的那一句。prev 是上一帧的结果，消息没变就原样复用
    pub(in crate::view) fn vn_line(&mut self, prev: Option<VnLine>) -> Option<VnLine> {
        let m = self.messages.iter_mut().rev().find(|m| m.collapse.is_none())?;
        let key = (m.id, m.text.len(), m.done, m.error);
        if let Some(p) = prev.filter(|p| p.key == key) {
            return Some(p);
        }
        let text = match m.markdown() {
            Some(md) => {
                let mut s = String::new();
                flatten(&md.doc.blocks, &mut s);
                s
            }
            None => m.text.clone(),
        };
        Some(VnLine {
            key,
            role: m.role,
            text: text.trim().to_owned().into(),
            waiting: m.text.is_empty() && !m.done,
            error: m.error,
            speaker: None,
            nameless: false,
        })
    }

    /// 对白框的名牌：(说话的人, 这句话不显示名字)。说话的人是不入场说话写的名字、最新一条回复里第一个 `<state>` 写的人物，
    /// 或者唯一登场的那个
    pub(super) fn vn_speaker(&self, chars: &[VnCharacter]) -> (Option<String>, bool) {
        let Some(m) = self.messages.iter().rev().find(|m| m.collapse.is_none()).filter(|m| m.role == Role::Assistant) else {
            return (None, false);
        };
        if m.nameless {
            return (None, true);
        }
        // 群聊成员说的：名牌就是 TA
        if let Some((plate, _)) = &m.stage_name {
            return (Some(plate.clone()), false);
        }
        if let Some(t) = m.stage_tags().iter().find(|t| t.kind == TagKind::Offstage && !t.char.is_empty()) {
            return (Some(t.char.clone()), false);
        }
        let tag = m.stage_tags().iter().find(|t| t.kind == TagKind::State).map(|t| t.char.as_str());
        (crate::ai::stage::speaker(&self.stage_cast(chars), tag).map(str::to_owned), false)
    }

    /// 对话里的标记，从新到旧。limit：最多看最近多少条消息
    pub(super) fn tags_newest(&self, limit: usize) -> impl Iterator<Item = &StageTag> {
        let pending = self.turn.as_ref().map_or(&[][..], |t| t.pending_tags());
        let said = self
            .messages
            .iter()
            .rev()
            .filter(|m| m.collapse.is_none() && !m.error)
            .take(limit).flat_map(|m| {
            // 群聊成员只能换自己演的人物的形象
            let own = move |t: &&StageTag| match (&m.stage_name, t.kind) {
                (Some((_, cast)), TagKind::State | TagKind::Quiet) => cast.as_deref().is_some_and(|c| crate::ai::stage::same(c, &t.char)),
                _ => true,
            };
                m.hidden_tags.iter().rev().chain(m.stage_tags().iter().rev()).filter(own)
            });
        pending.iter().rev().chain(said)
    }

    /// 人物名单，在不在画面上已按对话里的入场、退场算好
    pub(in crate::view) fn stage_cast(&self, chars: &[VnCharacter]) -> Vec<VnCharacter> {
        let mut cast = chars.to_vec();
        crate::ai::stage::apply_presence(&mut cast, self.tags_newest(usize::MAX));
        cast
    }

    /// 每个登场人物此刻该显示的形象：按对话里最近的视觉小说标记（从新到旧，见 stage.rs）
    pub(in crate::view) fn stage_picks(&self, chars: &[VnCharacter]) -> Vec<(u64, u64, bool)> {
        crate::ai::stage::resolve(&self.stage_cast(chars), self.tags_newest(64))
    }

    /// 舞台此刻的焦点。跟着说话的人：回复按对白框的名牌；用户说话时（正在打字，或最新一条是提问）、
    /// 看不出是谁说的、不显示名字时无焦点。画面外的声音名字对不上画面上的人，同样全部变暗。还没有对话时谁都不变暗
    pub(in crate::view) fn stage_focus(&self, chars: &[VnCharacter], mode: VnFocus, typing: bool) -> Focus {
        if self.messages.iter().all(|m| m.collapse.is_some()) {
            return Focus::Off;
        }
        match mode {
            VnFocus::Off => Focus::Off,
            VnFocus::Ai => crate::ai::stage::focus_of(self.tags_newest(64)),
            VnFocus::Speaker if typing => Focus::Names(Vec::new()),
            VnFocus::Speaker => Focus::Names(self.vn_speaker(chars).0.into_iter().collect()),
        }
    }
}

/// 视觉小说页面右上角的圆钮：浮在任意背景上都看得清
/// 右上角按钮的直径与间距
pub(super) const VN_BUTTON: f32 = 34.0;
pub(super) const VN_BUTTON_GAP: f32 = 8.0;
/// 设置抽屉滑出这么多（进度）时右上角的按钮已经完全淡掉：它们贴着右边，抽屉很快就盖过来
pub(super) const SETTINGS_HIDE: f32 = 0.25;

impl ChatRoot {
    pub(in crate::view) fn open_vn(&mut self, delay: f32, _fx: &mut Fx<Self>) {
        self.chat.close_actions();
        self.chat.set_vn_stage(true);
        self.vn.set_open(true, delay);
    }

    pub(in crate::view) fn close_vn(&mut self, _fx: &mut Fx<Self>) {
        self.chat.set_vn_stage(false);
        self.vn.set_open(false, 0.0);
    }

    /// 页面收起了一阵还没再打开：立绘原图、动态模型（贴图各一份在内存和显存里）都放掉，下次用时再读。
    /// 设置面板开着时可能正显示着它们的缩略图，等它关上
    pub(super) fn unload_cast_later(&mut self, fx: &mut Fx<Self>) {
        let post = fx.post();
        self.cast_unload = Some(fx.spawn(async move {
            loop {
                silky_flat::Timer::after(UNLOAD_CAST_AFTER).await;
                let done = post
                    .ask(|root: &mut ChatRoot, fx| {
                        if root.vn.is_open() {
                            return true;
                        }
                        if root.drawers.right.is_open() {
                            return false;
                        }
                        root.cast.unload(fx);
                        true
                    })
                    .await;
                if done.unwrap_or(true) {
                    break;
                }
            }
        }));
    }

    /// 这一帧舞台上的人物（主界面坐标）。页面完全收起后放掉舞台用的图，动态渲染随之停下
    pub(in crate::view) fn vn_cast(&mut self, f: Option<VnFrame>, w: f32, h: f32, lighting: Option<ActorLighting>, fx: &mut Fx<Self>) -> Vec<Sprite> {
        self.cast.set_lighting(lighting);
        let Some(f) = f else {
            if std::mem::take(&mut self.cast_on_stage) {
                self.cast.release_all_stage();
                self.unload_cast_later(fx);
            }
            return Vec::new();
        };
        let chars = self.store.settings.vn.characters.clone();
        // 页面在收起（还没卷回去）时名单按空算：人物先退场，马上又打开时才会重新登场；否则他们一直站着，没有入场动画
        let mut picks = if self.vn.is_open() { self.chat.stage_picks(&chars) } else { Vec::new() };
        // 关掉了换形象的动画：都按悄悄换走，直接换图
        if !self.store.settings.vn.switch_motion {
            picks.iter_mut().for_each(|p| p.2 = true);
        }
        let typing = self.input.typing();
        let project = self.chat.scope().0;
        let focus = self.chat.stage_focus(&chars, self.store.settings.vn_focus(project), typing);
        let sf = fx.pane().scale_factor();
        self.cast.sync(&chars, fx);
        let stage = self.cast.stage(&picks, &chars, &focus, w, h, sf, smootherstep(f.content));
        self.cast_on_stage = true;
        self.cast_live = stage.live;
        if stage.moving {
            fx.pane().request_frame();
        } else if stage.live {
            // 界面没变、只有人物在动：不重写表，每帧只取只读的世界推进一帧
            fx.pane().replay_frames(|rt| rt.world::<World>().is_some_and(|w| w.cast.tick_stage()));
        }
        stage.sprites
    }

    pub(in crate::view) fn toggle_vn(&mut self, fx: &mut Fx<Self>) {
        if self.vn.is_open() {
            self.close_vn(fx);
        } else {
            let delay = if self.drawers.any_open() { FROM_DRAWER_DELAY } else { 0.0 };
            self.close_drawers(fx);
            self.open_vn(delay, fx);
        }
    }

    /// 打开视觉小说时帘幕要不要再等等：背景图做好、淡入完了才落（见 Vn::release）。用天空、纯黑、读不出来的不用等
    pub(in crate::view) fn vn_hold(&mut self, fx: &mut Fx<Self>) {
        if !self.vn.waiting() {
            return;
        }
        let ready = self.vn_sky().is_some()
            || !matches!(self.backdrop.source(), Source::Loading | Source::Ready)
            || self.vn_image(fx).is_some_and(|(_, fade)| fade >= 0.999);
        if self.vn.release(ready) {
            fx.pane().request_frame();
        }
    }

    /// 帘幕用的背景图（按 cover 铺满窗口）
    pub(super) fn vn_image(&mut self, fx: &mut Fx<Self>) -> Option<(Arc<Bitmap>, f32)> {
        let r = self.backdrop.image(fx);
        if r.as_ref().is_some_and(|(_, fade)| *fade < 1.0) {
            fx.pane().request_frame();
        }
        r
    }

    /// 舞台此刻的天空：这个页面用天空时才有
    pub(in crate::view) fn vn_sky(&self) -> Option<&Arc<SkyHost>> {
        (look().sky_vn && self.sky.scene().is_some()).then_some(&self.sky)
    }

    /// 帘幕的背景，窗口大小
    pub(in crate::view) fn vn_scenery(&mut self, w: f32, h: f32, fx: &mut Fx<Self>) -> Option<Scenery> {
        if let Some(sky) = self.vn_sky() {
            return Some(Scenery::Sky(sky.clone()));
        }
        let frame = self.backdrop.frame(fx)?;
        let video = match &frame {
            BgFrame::Still(_, fade) => {
                if *fade < 1.0 {
                    fx.pane().request_frame();
                }
                let sf = fx.pane().scale_factor();
                self.backdrop.video((w * sf).round() as u32, (h * sf).round() as u32, fx)
            }
            BgFrame::Swap { new, out, .. } => {
                if new.is_some() || *out {
                    fx.pane().request_frame();
                }
                None
            }
        };
        let path = self.backdrop.path().to_owned();
        let light = self.image_light_look(&path, fx).and_then(|(depth, look)| {
            if !matches!(frame, BgFrame::Still(_, fade) if fade >= 1.0) || look.strength <= 0.0 {
                return None;
            }
            let page = &self.store.settings.page;
            self.relight.lamp.set(look, page.sky_actor_keep, page.sky_actor_eyes);
            let draw = RelightDraw::new(self.relight.clone(), depth, look, 0.0, 1.0).on_stage();
            Some((Custom::new(Arc::new(draw)), ActorLighting::Lamp(self.relight.lamp.clone())))
        });
        Some(Scenery::Image { frame, video, light })
    }

    /// 视觉小说页面这一帧的样子：帘幕的各片、按钮（见 Stage::stage、upper、lower 与 buttons）
    pub(in crate::view) fn vn_stage(&self, f: VnFrame, area: VnArea, depth: &Depth, settings: f32, cast: Vec<Sprite>, scenery: Option<Scenery>) -> Stage {
        Stage {
            f,
            area,
            dx: depth.dx,
            open: self.vn.is_open(),
            blur: veil(depth.p),
            settings,
            scenery,
            cast: cast.into(),
        }
    }

    /// 对白框里此刻的那一句：交给输入框显示（见 vn_box.rs）。页面收起时为 None
    pub(in crate::view) fn vn_dialogue_line(&mut self, f: Option<VnFrame>) -> Option<VnLine> {
        f?;
        let prev = self.vn.line.take();
        self.vn.line = self.chat.vn_line(prev);
        // 回复的名牌换成说话的人物：标记里写的，或者唯一登场的那个
        if let Some(line) = self.vn.line.as_mut().filter(|l| l.role == Role::Assistant) {
            let chars = &self.store.settings.vn.characters;
            let (speaker, nameless) = self.chat.vn_speaker(chars);
            line.speaker = speaker.map(Str::from);
            line.nameless = nameless;
        }
        self.vn.line.clone()
    }
}
