//! 流式输入：把推进来的文字切段、随时间推进、定稿，以及测试用的渐显颜色。

use std::time::Instant;

#[cfg(test)]
use silky_flat::Hsl;
#[cfg(test)]
use smallvec::SmallVec;
use unicode_segmentation::UnicodeSegmentation;

use crate::ai::tools::Tool;
use crate::consts::*;
#[cfg(test)]
use crate::util::{alpha_eased, alpha_linear, smootherstep};
use crate::util::{exp_blend, grapheme_prefix, precut, sanitize_text};

use super::*;

impl Message {
    /// 流式输出的一段：先滤掉视觉小说标记（原文另存），再追加到正文
    pub(crate) fn push(&mut self, raw: &str, wall: Instant) {
        if raw.is_empty() || self.finalized || self.done { return; }
        let Some(st) = &mut self.stage else {
            self.push_text(raw, wall);
            return;
        };
        if st.raw.len() + raw.len() <= self.max_bytes.saturating_mul(2) {
            st.raw.push_str(raw);
        } else {
            st.overflow = true;
        }
        let shown = st.filter.feed(raw, &mut st.tags);
        trim_tags(&mut st.tags);
        // 回复开头单独的空白（标记之间的换行）不算内容：只有标记的回复不该先冒出一个空的对话框
        if self.text.is_empty() && shown.trim().is_empty() {
            return;
        }
        self.push_text(&shown, wall);
    }

    /// 流式输出里的工具：不显示，只进原文，舞台上的标记与不显示名字记下来
    pub(crate) fn push_tool(&mut self, tool: &Tool) {
        let Some(st) = &mut self.stage else { return };
        let raw = tool.raw();
        st.tooled = true;
        st.tags.extend(tool.stage_tag());
        trim_tags(&mut st.tags);
        self.nameless |= *tool == Tool::NoName;
        if st.raw.len() + raw.len() <= self.max_bytes.saturating_mul(2) {
            st.raw.push_str(&raw);
        } else {
            st.overflow = true;
        }
    }

    pub(super) fn push_text(&mut self, raw: &str, wall: Instant) {
        if raw.is_empty() || self.finalized || self.done { return; }

        let skip_lf = self.last_cr && raw.starts_with('\n');
        self.last_cr = raw.ends_with('\r');
        let raw = if skip_lf { &raw[1..] } else { raw };
        if raw.is_empty() { return; }

        let hard_limit = self.max_bytes.saturating_sub(TRUNC_MARK.len());
        let budget = hard_limit.saturating_sub(self.text.len());
        if budget == 0 {
            self.mark_truncated();
            return;
        }

        let (raw, was_precut) = precut(raw, budget);
        let norm = sanitize_text(raw, true);
        let slice = grapheme_prefix(&norm, budget);
        let is_trunc = was_precut || slice.len() < norm.len();

        if slice.is_empty() {
            if is_trunc { self.mark_truncated(); }
            return;
        }

        let old_total = self.unit_count();

        self.off.pop();
        let resume = self.off.pop().unwrap_or(0).min(self.text.len());
        self.text.push_str(slice);
        for (i, _) in self.text[resume..].grapheme_indices(true) {
            self.off.push(resume + i);
        }
        self.off.push(self.text.len());
        self.cache = None;

        if is_trunc { self.mark_truncated(); }

        let added = self.unit_count().saturating_sub(old_total);
        if added == 0 { return; }

        if self.shown > old_total as f32 {
            self.solid = old_total;
            self.shown = old_total as f32;
        }

        if let Some(prev) = self.last_arrival {
            let gap = wall.saturating_duration_since(prev).as_secs_f32();
            if gap <= 0.5 {
                let inst_rate = added as f32 / gap.max(0.004);
                self.rate = Some(match self.rate {
                    None => inst_rate,
                    Some(r) => r + (inst_rate - r) * exp_blend(RATE_TAU, gap),
                });
            } else {
                self.rate = None;
            }
        }
        self.last_arrival = Some(wall);
    }

    pub(crate) fn advance(&mut self, dt: f32, wall: Instant) {
        let now = silky_flat::ease::secs(wall);
        if !self.finalized && self.done && self.stream_drained() {
            self.finalize();
        }
        let shrunk = self.md.as_ref().map_or(0.0, |md| md.thinks.iter().map(ThinkCard::take_shrunk).sum());
        if let Some(b) = &mut self.box_anim {
            b.give_back(shrunk);
            let natural = self.box_natural.get();
            // 内容区的内边距：框的边缘比字多出这么多
            let (ox, oy) = self.box_origin.get();
            let shown = self.box_reveal.take_extent().map(|(r, b)| (r - ox + BOX_PAD.0, b - oy + BOX_PAD.1));
            let ink = self.box_reveal.take_ink().map(|b| b - oy + BOX_PAD.1);
            b.step(natural, shown, ink, crate::motion::spring::since(self.stepped, now));
            if self.finalized && b.settled(natural, now) {
                self.box_anim = None;
            }
        }
        self.stepped = now;
        if self.quiet() { return; }

        if self.finalized { return; }

        let total = self.unit_count() as f32;
        let fade_target = total + EDGE_WINDOW_F32;

        if self.done && self.shown >= fade_target - 0.05 {
            self.finalize();
            return;
        }

        let idle = self.last_arrival.map_or(0.0, |t| wall.saturating_duration_since(t).as_secs_f32());
        let stalled = idle > STALL_SEC;

        let want = if self.done {
            ((fade_target - self.shown) / DRAIN_TAU).max(REVEAL_MIN)
        } else {
            let backlog_real = (total - self.shown).max(0.0);
            let mut rate = self.rate.unwrap_or(24.0);
            if stalled {
                rate *= 1.0 - exp_blend(1.2, dt);
                self.rate = Some(rate);
            }
            let target_backlog = (rate * BUFFER_SEC).clamp(3.0, 48.0);
            let w = (rate + (backlog_real - target_backlog) / CATCHUP_TAU).clamp(0.0, REVEAL_MAX);
            if backlog_real > 0.5 {
                w.max(REVEAL_FLOOR)
            } else if stalled {
                w.max((fade_target - self.shown) / DRAIN_TAU).max(REVEAL_FLOOR)
            } else {
                w
            }
        };

        self.speed += (want - self.speed) * exp_blend(SPEED_TAU, dt);
        let max_shown = if self.done || stalled { fade_target } else { total };
        self.shown = (self.shown + self.speed * dt).min(max_shown);
        self.solid = self
            .solid
            .max((self.shown.floor() as usize).saturating_sub(EDGE_WINDOW).min(total as usize));

        if self.done && self.shown >= fade_target - 0.05 {
            self.finalize();
        }
    }

    /// 继续（Continue）：写完的回复重新打开，接下来推进来的字接在后面，照流式输出那样淡入；已有的字不动，用时不重算
    pub(crate) fn reopen(&mut self) {
        if !self.done {
            return;
        }
        if self.stage.is_none() {
            self.stage = Some(Box::new(StageText { raw: self.text.clone(), ..StageText::default() }));
        }
        self.off.clear();
        self.off.extend(self.text.grapheme_indices(true).map(|(i, _)| i));
        self.off.push(self.text.len());
        let units = self.off.len() - 1;
        (self.shown, self.solid, self.speed) = (units as f32, units, 0.0);
        (self.rate, self.last_arrival, self.last_cr) = (None, None, false);
        (self.done, self.finalized) = (false, false);
        self.cache = None;
        // 框从此刻的大小跟着新长出来的行长高
        if self.box_anim.is_none() {
            let (w, h) = self.box_natural.get();
            if h > 0.0 {
                self.box_anim = Some(BoxAnim::new(w, h, false));
            }
        }
    }

    pub(crate) fn finalize(&mut self) {
        if self.finalized { return; }
        self.done = true;
        self.stop_clock();
        self.off = Vec::new();
        self.speed = 0.0;
        self.solid = 0;
        self.shown = self.text.len() as f32;
        self.finalized = true;
    }

    #[cfg(test)]
    pub(crate) fn prepare(&self, fg: Hsl) -> InkList {
        let mut hl: InkList = SmallVec::new();
        if self.finalized { return hl; }
        let total = self.unit_count();
        if total == 0 { return hl; }

        let n = (self.shown.floor().max(0.0) as usize).min(total);
        let transparent = alpha_linear(fg, 0.0);

        let fade_from = n.saturating_sub(EDGE_WINDOW).max(self.solid.min(n));
        for i in fade_from..n {
            let d = (self.shown - i as f32).clamp(0.0, EDGE_WINDOW_F32);
            let a = smootherstep(d / EDGE_WINDOW_F32);
            let (s, e) = (self.off[i], self.off[i + 1]);
            if s < e {
                hl.push((s..e, alpha_eased(fg, a)));
            }
        }

        if n < total {
            let s = self.off[n];
            if s < self.text.len() {
                hl.push((s..self.text.len(), transparent));
            }
        }
        hl
    }
}
