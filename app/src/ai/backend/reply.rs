//! 回复：先识别附件，再联网搜索，组好请求发出去，把字节环里的文字与调用交给聊天页。

use std::rc::Rc;

use serde_json::json;
use silky_flat::{Fx, Post, Task};
use stream_pipe::client::{ChatJob, StreamState, Wire};
use stream_pipe::dialect::{Dialect, FrameSplit, Piece};
use stream_pipe::net::{ApiKey, NetTarget};
use stream_pipe::search::context_block;
use stream_pipe::tts::{parse_transcript, transcribe_job};

use crate::ai::native;
use crate::ai::prompt;
use crate::data::store::{AttachKind, Attachment, NativeMedia, RecognizeApi, Settings};
use crate::data::{attach, usage};
use crate::i18n::{tr, trf};
use crate::text::message::Role;
use crate::view::World;

use super::*;

impl Backend {
    /// 还没识别过的附件交给识别模型。结果记回消息上（下次不用再识别），并接在这条消息的上下文后面；
    /// 识别失败也照常回答，只在回复上方注明
    pub(super) async fn run_recognize(me: &Rc<Self>,
        req: &mut ReplyRequest,
        bot_index: usize,
        bot_id: u64,
        post: &Post<World>,
    ) {
        for job in std::mem::take(&mut req.recognize) {
            let label = tr(job.att.kind.label());
            let note = trf("正在识别{}：{}", &[&label, &job.att.name]);
            post.send(move |w: &mut World, _| w.chat.set_reply_note(bot_index, bot_id, Some(note.into())));
            match me.clone().recognize(&req.settings, &job.att, post).await {
                Ok(note) => {
                    if let Some(m) = req.history.get_mut(job.at) {
                        m.text.push_str(&crate::view::attachment_note(&job.att, &note));
                    }
                    let (msg, index) = (job.msg, job.index);
                    post.send(move |w: &mut World, _| w.chat.set_attachment_note(msg, index, note, &mut w.store));
                }
                Err(e) => {
                    let line = trf("{}识别失败：{}", &[&label, &(e.chars().take(80).collect::<String>())]);
                    post.send(move |w: &mut World, _| w.chat.set_reply_note(bot_index, bot_id, Some(line.into())));
                }
            }
        }
    }
}

impl Backend {
    /// 让识别模型把一个附件变成文字
    pub(super) async fn recognize(self: Rc<Self>, s: &Settings, a: &Attachment, post: &Post<World>) -> Result<String, String> {
        let r = s.media.recognizer(a.kind).ok_or(tr("这种附件不用识别"))?;
        let ep = Endpoint::recognizer(s, r);
        let own = r.prompt.trim();
        let (preset, keep) = match a.kind {
            AttachKind::Video => (prompt::VIDEO_PROMPT, 0),
            AttachKind::Audio => (prompt::AUDIO_PROMPT, 0),
            _ => (prompt::VISION_PROMPT, s.media.native.max_edge),
        };
        let text = if own.is_empty() { preset } else { own }.to_owned();
        if a.kind == AttachKind::Audio && r.api == RecognizeApi::Transcribe {
            let att = a.clone();
            let (url, key, model) = (ep.url, ep.key, ep.model);
            let wire = wire_for(ep.protocol, true);
            let job = post
                .bg(async move {
                    // 与识别图片、视频同一个上限：几百兆的录音不必整个读进内存才被接口拒掉
                    let bytes = silky_rig::read_limited(std::path::Path::new(&att.path), u64::from(MAX_RECOGNIZE_MB) << 20, tr("录音"))?;
                    transcribe_job(&url, &key, &model, &att.name, &att.mime, &bytes, wire).map_err(|e| format!("{e:#}"))
                })
                .await;
            let mut job = job?;
            add_proxy(&mut job.target, job.wire)?;
            let client = self.client.as_ref().map_err(Clone::clone)?;
            let reply = client.http(job).await.map_err(|_| tr("网络线程已退出").to_string())?.map_err(|e| format!("{e:#}"))?;
            return parse_transcript(&reply).map_err(|e| format!("{e:#}"));
        }
        // 识别模型能收多大的文件是它的事，这里只按识别用的尺寸缩图
        let native = NativeMedia { max_edge: keep, max_mb: MAX_RECOGNIZE_MB, ..NativeMedia::default() };
        let att = a.clone();
        let part = post
            .bg(async move { attach::encode(&att, &native).map(|e| media_part(&att, &e, "auto")) })
            .await?;
        let msg = json!({ "role": "user", "content": [{ "type": "text", "text": text }, part] });
        self.complete(ep, vec![msg]).await
    }

    pub(super) fn prepare(&self, req: &ReplyRequest) -> Result<(NetTarget, ApiKey, Wire, Chat), String> {
        let s = &req.settings;
        if s.api_key.trim().is_empty() {
            return Err(tr("还没有配置 API Key：点击右上角的设置按钮，填写 API 地址与 Key 后即可对话").into());
        }
        if s.model.trim().is_empty() {
            return Err(tr("还没有选择模型：在设置中获取模型列表并选择一个").into());
        }
        let (mut target, wire, chat) = chat_target(&s.chat_url(), s.protocol, s.api_kind, &s.model)?;
        // 带工具时 Chat Completions 也攒原生记录：思考模式下的 reasoning_content 得传回去
        target.record = !req.tools.is_empty();
        if !s.page.streaming && req.tools.is_empty() && chat.dialect == Dialect::Chat {
            // 非流式：模型生成完之前一个字节都不会来，流式的那两个超时会把正常的长回复判成失败
            target.timeouts.response_header = WHOLE_REPLY_TIMEOUT;
            target.timeouts.stream_idle = WHOLE_REPLY_TIMEOUT;
        }
        Ok((target, key_for(&s.api_key)?, wire, chat))
    }

    /// 开了联网搜索且已配置：先搜索（同时预热聊天连接），结果作为参考资料交给模型；搜索失败照常回答，只在回复上方注明
    /// 群聊里一个成员的回复（见 view/chat/group.rs）：内容按通道送给聊天页，由它决定什么时候播。
    /// 不联网搜索、不识别附件、不走原生调用：每个成员每轮都发一次，这些都会成倍地重复
    pub(crate) fn request_lane(self: &Rc<Self>, req: ReplyRequest, lane: u64, fx: &mut Fx<World>) -> Task<()> {
        let me = self.clone();
        let post = fx.post();
        fx.spawn(async move {
            let started = me.prepare(&req).and_then(|(target, key, wire, chat)| {
                let body = reply_body(&req, None, &chat);
                me.client.as_ref().map_err(Clone::clone).map(|client| client.stream_chat(ChatJob { target, key, body, wire }))
            });
            let mut stream = match started {
                Ok(s) => s,
                Err(e) => {
                    post.send(move |w: &mut World, fx| w.chat.lane_end(lane, Some(e), &mut w.store, fx));
                    return;
                }
            };
            let (mut buf, mut split, mut pieces) = (String::new(), FrameSplit::default(), Vec::new());
            let mut tally = Tally::new(&req);
            loop {
                let state = stream.drain(&mut buf);
                split.push(&std::mem::take(&mut buf), &mut pieces);
                for p in pieces.drain(..) {
                    // 原生调用与记录不会有：请求里没带工具
                    let chunk = match p {
                        Piece::Text(chunk) => chunk,
                        Piece::Usage(t) => {
                            tally.got = Some(t);
                            continue;
                        }
                        _ => continue,
                    };
                    tally.out += usage::guess_tokens(&chunk);
                    let alive = post.ask(move |w: &mut World, fx| w.chat.lane_push(lane, &chunk, &mut w.store, fx)).await;
                    if !alive.unwrap_or(false) {
                        return;
                    }
                }
                if let StreamState::Finished(err) = state {
                    tally.book(&post);
                    let err = err.map(|e| trf("请求失败：{}", &[&e]));
                    post.send(move |w: &mut World, fx| w.chat.lane_end(lane, err, &mut w.store, fx));
                    return;
                }
                if stream.arm() {
                    stream.wait().await;
                }
            }
        })
    }

    pub(crate) fn request_reply(
        self: &Rc<Self>,
        mut req: ReplyRequest,
        bot_id: u64,
        bot_index: usize,
        fx: &mut Fx<World>,
    ) -> Task<()> {
        let search = &req.settings.search;
        // 等待结束后自己接着行动时，最后一条是程序的通知，没有可搜的提问
        let query = req
            .history
            .last()
            .filter(|m| m.role == Role::User && !crate::ai::tools::is_note(&m.text))
            .map(|m| m.text.split(crate::view::ATTACH_MARK).next().unwrap_or_default().to_owned())
            .filter(|q| !q.trim().is_empty());
        let searching = match query {
            Some(q) if search.enabled && search.configured() => {
                self.prewarm(&req.settings);
                Some((self.search(search, req.settings.protocol, &q), q))
            }
            _ => None,
        };
        let me = self.clone();
        let post = fx.post();
        fx.spawn(async move {
            Self::run_recognize(&me, &mut req, bot_index, bot_id, &post).await;
            let mut context = None;
            // 回复上方此刻该留着的说明：发完附件后换回它（没联网搜索就是没有）
            let mut kept: Option<silky_flat::Str> = None;
            if let Some((fut, q)) = searching {
                post.send(move |w: &mut World, _| w.chat.set_reply_note(bot_index, bot_id, Some(tr("正在联网搜索…").into())));
                let note = match fut.await {
                    Ok((hits, dt)) if !hits.is_empty() => {
                        context = Some(context_block(&q, &hits));
                        let sources = hits.iter().map(|h| crate::data::store::WebSource { title: h.title.clone(), url: h.url.clone(), snippet: h.snippet.clone() }).collect();
                        post.send(move |w: &mut World, _| w.chat.set_reply_sources(bot_index, bot_id, sources));
                        trf("已联网搜索 · {} 条参考 · {} ms", &[&hits.len(), &dt.as_millis()])
                    }
                    Ok(_) => tr("联网搜索没有找到结果").to_owned(),
                    Err(e) => trf("联网搜索失败：{}", &[&(e.chars().take(80).collect::<String>())]),
                };
                kept = Some(note.into());
                let note = kept.clone();
                post.send(move |w: &mut World, _| w.chat.set_reply_note(bot_index, bot_id, note));
            }
            let prepared = me.prepare(&req);
            let mut tally = Tally::new(&req);
            let started = match prepared {
                Ok((target, key, wire, chat)) => {
                    let (dialect, by) = (chat.dialect, chat.by.clone());
                    let body = if req.history.iter().any(|m| !m.media.is_empty()) {
                        post.send(move |w: &mut World, _| w.chat.set_reply_note(bot_index, bot_id, Some(tr("正在发送附件…").into())));
                        let body = post.bg(async move { reply_body(&req, context.as_deref(), &chat) }).await;
                        post.send(move |w: &mut World, _| w.chat.set_reply_note(bot_index, bot_id, kept));
                        body
                    } else {
                        reply_body(&req, context.as_deref(), &chat)
                    };
                    me.client.as_ref().map_err(Clone::clone).map(|client| (client.stream_chat(ChatJob { target, key, body, wire }), dialect, by))
                }
                Err(e) => Err(e),
            };
            let (mut stream, dialect, by) = match started {
                Ok(s) => s,
                Err(e) => {
                    post.send(move |w: &mut World, fx| w.chat.finish_reply(bot_index, bot_id, Some(e), &mut w.store, fx));
                    return;
                }
            };
            // ChatStream 随本任务释放：ChatView 丢弃任务（Esc、发送新消息、切换对话）即取消请求
            let (mut buf, mut split, mut pieces) = (String::new(), FrameSplit::default(), Vec::new());
            loop {
                let state = stream.drain(&mut buf);
                split.push(&std::mem::take(&mut buf), &mut pieces);
                // 正文照旧交给回复；原生调用换成标记（见 turn.rs 的 push_native_call），原生记录先记在这一轮上
                for p in pieces.drain(..) {
                    let alive = match p {
                        Piece::Text(chunk) => {
                            tally.out += usage::guess_tokens(&chunk);
                            post.ask(move |w: &mut World, fx| w.chat.push_reply(bot_index, bot_id, &chunk, &mut w.store, fx)).await
                        }
                        Piece::Call { id, name, args } => {
                            post.ask(move |w: &mut World, fx| w.chat.push_native_call(bot_id, id, &name, &args, &mut w.store, fx)).await
                        }
                        Piece::Record(v) => {
                            let rec = native::wrap_record(dialect, &by, v);
                            post.ask(move |w: &mut World, _| w.chat.set_native_record(bot_id, rec)).await
                        }
                        Piece::Usage(t) => {
                            tally.got = Some(t);
                            continue;
                        }
                    };
                    if !alive.unwrap_or(false) {
                        return;
                    }
                }
                if let StreamState::Finished(err) = state {
                    tally.book(&post);
                    let err = err.map(|e| trf("请求失败：{}", &[&e]));
                    post.send(move |w: &mut World, fx| w.chat.finish_reply(bot_index, bot_id, err, &mut w.store, fx));
                    return;
                }
                if stream.arm() {
                    stream.wait().await;
                }
            }
        })
    }
}
