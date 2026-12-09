//! 入场与收尾的进度：复制的文字、入场走到哪儿、静止与收起的判断、高度的记录。

use std::time::Instant;

use silky_flat::Str;

use crate::consts::*;
use crate::motion::spring::{Damping, Spring};
use silky_flat::rise::RiseCache;

use super::*;

impl Message {
    /// 输出结束：标记过滤器里扣着的文字放出来（没写完的半截标记丢掉）
    pub(crate) fn flush_stage(&mut self, wall: Instant) {
        let rest = match &mut self.stage {
            Some(s) => s.filter.finish(),
            None => return,
        };
        self.push_text(&rest, wall);
    }

    /// 去掉 Markdown 标记的纯文字（朗读）
    pub(crate) fn plain_text(&mut self) -> String {
        match self.markdown() {
            Some(md) => md.doc.plain_text(),
            None => self.text.clone(),
        }
    }

    /// 选取卡片里的文字：按原文的顺序，每段思考过程都在它出现的地方，与正文之间空一行。只有思考过程的回复也有内容可选
    pub(crate) fn select_text(&mut self) -> String {
        match self.markdown() {
            Some(md) => md.doc.select_text(),
            None => self.text.clone(),
        }
    }

    /// 工具栏“复制”：(复制的文字, 复制的是不是思考过程, 变色的字节数)。复制正文（不含思维链）；
    /// 只有思考过程的回复复制思考过程。字节数按叶子算，与绘制时的叶子偏移一致（正文与思考过程各从 0 数起）
    pub(crate) fn copy_text(&mut self) -> (String, bool, usize) {
        let body = crate::text::markdown::strip_think(&self.text).trim().to_owned();
        let Some(md) = self.markdown() else { return (body, false, self.text.len());
        };
        let (think_bytes, body_bytes) = md.doc.leaf_bytes();
        if body.is_empty() && think_bytes > 0 {
            (md.doc.think_text(), true, think_bytes)
        } else {
            (body, false, body_bytes)
        }
    }

    /// 只带附件、没写字的提问：只画附件，不画写着“（附件）”的气泡
    pub(crate) fn attach_only(&self) -> bool {
        self.role == Role::User && self.text == ONLY_ATTACHMENTS && !self.attachments.is_empty()
    }

    /// 回复下方有生成的图片、视频（做好的、还在做的、失败的）：没有正文也算有内容
    pub(crate) fn has_media(&self) -> bool {
        self.role == Role::Assistant && (!self.gens.is_empty() || self.attachments.iter().any(|a| !a.gen.is_empty()))
    }

    /// 入场动画还没开始过（没有绘制过）
    pub(crate) fn rise_fresh(&self) -> bool {
        match &self.md {
            // 不只看第一片：收起的思考过程排在最前面，它的叶子可能一直没画过
            // 思考过程的标题行也算一片：只有思考过程、又收着的回复，开始入场的只有它
            Some(md) => md.caches.iter().all(RiseCache::is_fresh) && md.heads_fresh(),
            None => self.rise.is_fresh(),
        }
    }

    /// 绘制过，但入场还在等待开始
    pub(crate) fn rise_waiting(&self) -> bool {
        match &self.md {
            Some(md) => md.caches.iter().any(RiseCache::waiting),
            None => self.rise.waiting(),
        }
    }

    /// 所有字的入场都放完了
    pub(crate) fn rise_settled(&self, now: f64) -> bool {
        match &self.md {
            Some(md) => md.caches.iter().all(|c| c.settled(now)),
            None => self.rise.settled(now),
        }
    }

    /// 滚出视口：回到没绘制过的状态，滚回来时重播加载动画（见 RiseCache::rewind）
    pub(crate) fn rewind_rise(&mut self) {
        if self.head.at.is_some() || !self.rise_fresh() {
            self.rise.rewind();
            self.head.at = None;
            self.surface_enters = true;
            // 工具栏开着的话跟着正文重新加载（关着时下次拉出来也不会播）
            self.toolbar_at.set(f64::NAN);
            if let Some(md) = &self.md {
                md.caches.iter().for_each(RiseCache::rewind);
                for t in &md.thinks {
                    t.head_at.set(f64::NAN);
                    t.st.borrow_mut().unfolded = false;
                }
            }
            self.strip.rewind();
        }
    }

    /// 气泡、对话框这层底：第一个字开始入场后过了多久（秒，还没开始为负）。跟着字一起入场；不参与的为 None
    pub(crate) fn surface_elapsed(&self, now: f64) -> Option<f32> {
        if !self.surface_enters || !self.finalized || self.text.is_empty() || self.md.as_ref().is_some_and(|md| md.caches.is_empty()) {
            return None;
        }
        match self.rise_began() {
            Some(t) => Some((now - t) as f32),
            None => (self.rise_fresh() || self.rise_waiting()).then_some(-1.0),
        }
    }

    /// 第一个字开始入场的时刻（视图时钟，可以在将来）；还没排上的为 None。气泡的底、头像行都跟着它入场
    pub(crate) fn rise_began(&self) -> Option<f64> {
        match &self.md {
            // 思考过程收着时它的字不排版，框跟着标题行一起入场
            Some(md) => {
                let heads = md.thinks.iter().map(|t| t.head_at.get()).filter(|t| t.is_finite());
                md.caches.iter().filter_map(RiseCache::span).map(|s| s.0).chain(heads).min_by(f64::total_cmp)
            }
            None => self.rise.span().map(|s| s.0),
        }
    }

    /// 一个字都还没排上时问它：还没有字排上返回 true（见 rise_began）
    pub(crate) fn rise_watch(&self) -> impl Fn() -> bool + 'static {
        let caches: Vec<RiseCache> = match &self.md {
            Some(md) => md.caches.clone(),
            None => vec![self.rise.clone()],
        };
        move || caches.iter().all(|c| c.span().is_none())
    }

    /// 入场动画已结束的排版缓存释放掉（见 RiseCache::release_if_idle）
    pub(crate) fn release_rise(&self, now: f64) {
        self.rise.release_if_idle(now);
        if let Some(md) = &self.md {
            for c in &md.caches {
                c.release_if_idle(now);
            }
        }
    }

    pub(crate) fn shared_text(&mut self) -> Str {
        self.cache.get_or_insert_with(|| Str::from(self.text.clone())).clone()
    }

    /// shared_text 备好了（见 text_now）
    pub(crate) fn text_ready(&mut self) {
        if self.cache.is_none() {
            self.shared_text();
        }
    }

    /// 同 shared_text，只读的
    pub(crate) fn text_now(&self) -> Str {
        self.cache.clone().unwrap_or_else(|| Str::from(self.text.clone()))
    }

    #[inline]
    pub(crate) fn unit_count(&self) -> usize {
        if self.finalized { self.text.len() } else { self.off.len().saturating_sub(1) }
    }

    #[inline]
    pub(super) fn fade_target(&self) -> f32 { self.unit_count() as f32 + EDGE_WINDOW_F32 }

    #[inline]
    pub(super) fn stream_drained(&self) -> bool {
        self.shown >= self.fade_target() - 0.05
    }

    #[inline]
    pub(crate) fn mark_done(&mut self) {
        self.done = true;
        self.stop_clock();
    }

    /// 回复写完了：用时停在这里
    pub(super) fn stop_clock(&mut self) {
        if let Some(t) = self.began.take() {
            self.reply_ms = Some(t.elapsed().as_millis() as u64);
        }
    }

    /// 停止回复（Esc、停止按钮、发新消息打断、退出前收尾）收下这条消息：已收到的部分定稿保留。
    /// 与自然结束（end_reply 的 mark_done）一样让尾部与积压未入场的字按帧淡出，而不是直接 finalize——
    /// 那会把 shown 一步拉到全长，造成收尾爆闪（end_reply 特意用 mark_done 的原因，停止路径同样不该闪）。
    /// 落盘不受影响：写记录用的是整段 text（见 stored）
    pub(crate) fn halt(&mut self, wall: Instant) {
        self.flush_stage(wall);
        self.mark_done();
    }

    /// 还在等首字：此时没有任何可画的内容（也不再有等待动画），不必为它逐帧重绘
    #[inline]
    pub(super) fn awaiting_first(&self) -> bool {
        !self.done && self.unit_count() == 0
    }

    /// 到上一次推进为止没有要逐帧推进的了（入场按时间求值，由引擎每帧摆，不算）
    #[inline]
    pub(crate) fn quiet(&self) -> bool {
        let anim_done = self.box_anim.is_none_or(|b| b.settled(self.box_natural.get(), self.stepped));
        if self.finalized {
            anim_done
        } else {
            anim_done && (self.awaiting_first() || self.shown >= self.fade_target() - 0.05)
        }
    }

    /// 量得的高度。收起中的消息报告的是它实际占用的高度（元素高度 + 负的下边距），可以为负、不小于 −GAP_PX
    #[inline]
    pub(crate) fn measured_height(&self, gen: u64) -> Option<f32> {
        let (g, h) = self.measured.get();
        (g == gen && (h > 0.0 || self.collapse.is_some())).then_some(h)
    }

    /// 开始收起。还没量过高度（从没画出来过）的消息没有可播的动画，返回 false，由调用方直接移除
    /// 开始收起。side 不为 0 时先往那一侧滑出去（删除），滑到一半多后面的才补上来
    pub(crate) fn begin_collapse(&mut self, gen: u64, side: f32) -> bool {
        if self.collapse.is_some() {
            return true;
        }
        let Some(h) = self.measured_height(gen) else { return false;
        };
        let now = crate::motion::spring::now();
        let leave = (side != 0.0).then_some((now, side.signum()));
        let mut k = Spring::rest(1.0, COLLAPSE_OMEGA, Damping::Critical, 1e-3);
        k.aim(0.0, if leave.is_some() { now + f64::from(LEAVE_HOLD) } else { now });
        self.collapse = Some(Collapse { from_h: h, k, leave });
        true
    }

    pub(super) fn mark_truncated(&mut self) {
        self.done = true;
        self.stop_clock();
        if !self.text.ends_with(TRUNC_MARK) && self.text.len() + TRUNC_MARK.len() <= self.max_bytes {
            self.text.push_str(TRUNC_MARK);
            if !self.finalized { self.off.push(self.text.len()); }
            self.cache = None;
        }
    }
}
