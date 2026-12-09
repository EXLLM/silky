//! 朗读的音频输出：一个常驻的音频线程（`silky_audio`）持有系统输出设备，一次只播一段。
//!
//! 裸 PCM（24 kHz、s16le、单声道）边下边播：网络线程把响应体直接写进无锁 SPSC 字节环，
//! 播放端（`PcmSource`）在 cpal 的音频回调里从环上成块取样、就地换算成浮点，没有锁、没有逐块分配；
//! 先攒够约 0.15s 再出声，网络偶尔慢一拍时补静音而不是断开。环满时网络侧停止读取，背压经 TCP 窗口传回服务端。
//! 服务端返回 mp3 / wav 时收完整段再解码播放。停止播放即释放消费端，网络侧随之取消请求

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use tokio::sync::mpsc as tmpsc;

/// 一次朗读播到哪了：音频线程写，界面每帧读（朗读时读到哪亮到哪，见 text/flash.rs 的 ReadFront）。
/// 样本数按所有声道一起数
#[derive(Debug, Default)]
pub(crate) struct Progress {
    /// 每秒多少个样本（采样率 × 声道数）；0 为还不知道
    rate: AtomicU64,
    /// 已经交给输出设备的样本数
    played: AtomicU64,
    /// 已经收到的样本数
    received: AtomicU64,
    /// 全长；0 为还不知道（边下边播时收完才知道）
    total: AtomicU64,
    /// 正常播完（不是出错、被停止）
    complete: AtomicBool,
}

impl Progress {
    pub(crate) fn set_rate(&self, r: u64) {
        self.rate.store(r, Ordering::Relaxed);
    }
    pub(crate) fn add_played(&self, n: u64) {
        self.played.fetch_add(n, Ordering::Relaxed);
    }
    pub(crate) fn add_received(&self, n: u64) {
        self.received.fetch_add(n, Ordering::Relaxed);
    }
    pub(crate) fn set_total(&self, n: u64) {
        self.total.store(n, Ordering::Relaxed);
    }
    pub(crate) fn mark_complete(&self) {
        self.complete.store(true, Ordering::Relaxed);
    }
    fn received(&self) -> u64 {
        self.received.load(Ordering::Relaxed)
    }
    pub(crate) fn complete(&self) -> bool {
        self.complete.load(Ordering::Relaxed)
    }
    fn secs(&self, n: u64) -> f32 {
        match self.rate.load(Ordering::Relaxed) {
            0 => 0.0,
            r => n as f32 / r as f32,
        }
    }
    pub(crate) fn played_secs(&self) -> f32 {
        self.secs(self.played.load(Ordering::Relaxed))
    }
    pub(crate) fn received_secs(&self) -> f32 {
        self.secs(self.received.load(Ordering::Relaxed))
    }
    pub(crate) fn total_secs(&self) -> Option<f32> {
        match self.total.load(Ordering::Relaxed) {
            0 => None,
            n => Some(self.secs(n)),
        }
    }
}

/// 按文字估一段朗读要多久（秒）：音频收完之前不知道全长，读到哪先按它折算（见 ReadFront）。
/// 汉字约每秒四个，拉丁字母约每秒十三个，标点有停顿
pub(crate) fn estimate_secs(text: &str) -> f32 {
    text.chars()
        .map(|c| match c {
            c if c.is_whitespace() => 0.04,
            c if c.is_ascii_alphanumeric() => 0.075,
            '，' | '、' | ',' | ';' | '；' | ':' | '：' => 0.25,
            '。' | '！' | '？' | '.' | '!' | '?' | '…' => 0.4,
            c if c.is_ascii_punctuation() => 0.02,
            _ => 0.24,
        })
        .sum::<f32>()
        .max(0.5)
}

/// 一次朗读的进展，发回 UI
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum SpeakEvent {
    /// 开始出声（从发出请求算起的延迟）
    Started(Duration),
    /// 播完（或出错、被停止）
    Finished(Result<(), String>),
}

mod imp {
    use std::io::Cursor;
    use std::num::NonZero;
    use std::sync::{mpsc, Arc, OnceLock};
    use std::thread;
    use std::time::{Duration, Instant};

    use rodio::{Decoder, DeviceSinkBuilder, MixerDeviceSink, Player, Source};
    use stream_pipe::spsc::SendConsumer;
    use stream_pipe::tts::{wait_audio_kind, AudioKind, StreamHead, PCM_RATE};

    use crate::i18n::{tr, trf};
    use tokio::sync::mpsc as tmpsc;

    use super::{Progress, SpeakEvent};

    /// 出声前先攒够的数据量：约 0.15s
    const PRIME_BYTES: usize = PCM_RATE as usize * 2 * 15 / 100;
    /// 每次从环上最多取的字节数（约 0.17s）：回调里一次处理一小块，延迟与开销都小
    const REFILL_BYTES: usize = 8192;
    /// 有声音在播时，音频线程隔这么久看一眼是否播完
    const POLL: Duration = Duration::from_millis(40);
    /// 收完整段再解码（mp3 / wav）时最多收这么多：服务端不可信，一直往下发也不能把内存耗尽。
    /// 24 kHz 单声道的 wav 约 8 分钟，mp3 远不止
    const MAX_ENCODED_BYTES: usize = 24 << 20;

    pub(crate) struct Job {
        pub(crate) head: StreamHead,
        pub(crate) cons: SendConsumer,
        pub(crate) pcm: bool,
        pub(crate) t0: Instant,
        pub(crate) events: tmpsc::UnboundedSender<SpeakEvent>,
        pub(crate) progress: Arc<Progress>,
    }

    /// 播放的样本数记进 Progress：攒一小批再写，音频回调里不必每个样本都碰一次原子量
    struct Counted<S> {
        inner: S,
        progress: Arc<Progress>,
        pending: u64,
    }

    impl<S: Iterator<Item = f32>> Iterator for Counted<S> {
        type Item = f32;
        fn next(&mut self) -> Option<f32> {
            let v = self.inner.next();
            if v.is_some() {
                self.pending += 1;
            }
            if self.pending >= 256 || v.is_none() {
                self.progress.add_played(std::mem::take(&mut self.pending));
            }
            v
        }
    }

    impl<S: Source> Source for Counted<S> {
        fn current_span_len(&self) -> Option<usize> {
            self.inner.current_span_len()
        }
        fn channels(&self) -> NonZero<u16> {
            self.inner.channels()
        }
        fn sample_rate(&self) -> NonZero<u32> {
            self.inner.sample_rate()
        }
        fn total_duration(&self) -> Option<Duration> {
            self.inner.total_duration()
        }
    }

    enum Cmd {
        Play(Job),
        Stop,
    }

    pub(crate) struct Speaker {
        tx: Option<mpsc::Sender<Cmd>>,
    }

    /// 裸 PCM 流：音频回调里直接从字节环取样
    struct PcmSource {
        cons: SendConsumer,
        buf: Vec<f32>,
        pos: usize,
        /// 上一块末尾落单的低字节
        carry: Option<u8>,
        primed: bool,
        done: bool,
        started: Option<(Instant, tmpsc::UnboundedSender<SpeakEvent>)>,
        /// 流以错误结束时的原因。音频回调里不便发事件，播完时由音频线程取走
        failed: Arc<OnceLock<String>>,
        /// 收到多少、播了多少（补的静音不算）、全长多少（收完时）记在这里
        progress: Option<Arc<Progress>>,
        /// 还没记进 progress 的已播样本数
        played: u64,
    }

    impl PcmSource {
        fn refill(&mut self) {
            self.buf.clear();
            self.pos = 0;
            let (buf, carry, primed) = (&mut self.buf, &mut self.carry, &mut self.primed);
            let (taken, fin, avail) = self.cons.get_mut().with_readable(|a, b, fin| {
                let avail = a.len() + b.len();
                if !*primed && avail < PRIME_BYTES && !fin {
                    return (0, (0, fin, avail));
                }
                *primed = true;
                let take = avail.min(REFILL_BYTES);
                let mut it = a.iter().chain(b).take(take).copied();
                let mut lo = carry.take().or_else(|| it.next());
                while let Some(l) = lo {
                    match it.next() {
                        Some(h) => {
                            buf.push(f32::from(i16::from_le_bytes([l, h])) / 32768.0);
                            lo = it.next();
                        }
                        None => {
                            *carry = Some(l);
                            break;
                        }
                    }
                }
                (take, (take, fin, avail))
            });
            if let Some(p) = &self.progress {
                p.add_received(taken as u64 / 2);
                if fin {
                    // 收完了：全长 = 已经收到的 + 环上还剩的
                    p.set_total((p.received() + (avail - taken) as u64 / 2).max(1));
                }
            }
            if !self.buf.is_empty() {
                if let Some((t0, tx)) = self.started.take() {
                    let _ = tx.send(SpeakEvent::Started(t0.elapsed()));
                }
            }
            if fin && taken == 0 && self.buf.is_empty() {
                self.done = true;
                if let Some(p) = &self.progress {
                    p.add_played(std::mem::take(&mut self.played));
                }
                if let Some(e) = self.cons.get_mut().take_error() {
                    let _ = self.failed.set(e.to_owned());
                }
            }
        }
    }

    impl Iterator for PcmSource {
        type Item = f32;

        fn next(&mut self) -> Option<f32> {
            if self.pos >= self.buf.len() {
                if self.done {
                    return None;
                }
                self.refill();
                if self.done {
                    return None;
                }
                if self.pos >= self.buf.len() {
                    // 网络慢了一拍：补静音，等下一块
                    return Some(0.0);
                }
            }
            let v = self.buf[self.pos];
            self.pos += 1;
            // 补的静音不算播出去的
            if let Some(p) = &self.progress {
                self.played += 1;
                if self.played >= 256 {
                    p.add_played(std::mem::take(&mut self.played));
                }
            }
            Some(v)
        }
    }

    impl Source for PcmSource {
        fn current_span_len(&self) -> Option<usize> {
            None
        }
        fn channels(&self) -> NonZero<u16> {
            NonZero::<u16>::MIN
        }
        fn sample_rate(&self) -> NonZero<u32> {
            NonZero::new(PCM_RATE).unwrap_or(NonZero::<u32>::MIN)
        }
        fn total_duration(&self) -> Option<Duration> {
            None
        }
    }

    struct Playing {
        player: Player,
        events: tmpsc::UnboundedSender<SpeakEvent>,
        failed: Arc<OnceLock<String>>,
        progress: Arc<Progress>,
    }

    impl Playing {
        fn finish(self, r: Result<(), String>) {
            self.player.stop();
            let _ = self.events.send(SpeakEvent::Finished(r));
        }

        /// 播到头了：连接中途断开时也是这样结束的，要报成失败
        fn played_out(self) {
            let r = self.failed.get().map_or(Ok(()), |e| Err(e.clone()));
            if r.is_ok() {
                self.progress.mark_complete();
            }
            self.finish(r);
        }
    }

    fn open_sink(sink: &mut Option<MixerDeviceSink>) -> Result<&MixerDeviceSink, String> {
        if sink.is_none() {
            #[cfg(target_os = "ios")]
            spoken_audio_session();
            let mut s = DeviceSinkBuilder::open_default_sink().map_err(|e| trf("打开音频输出失败：{}", &[&e]))?;
            s.log_on_drop(false);
            *sink = Some(s);
        }
        sink.as_ref().ok_or_else(|| tr("音频输出不可用").to_owned())
    }

    /// iOS 默认的音频会话（SoloAmbient）跟着静音开关不出声：朗读是用户点了才放的内容，按播放类处理，
    /// 别的应用在放的声音（音乐、播客）压低让路而不是被停掉
    #[cfg(target_os = "ios")]
    fn spoken_audio_session() {
        use objc2_avf_audio::{AVAudioSession, AVAudioSessionCategoryOptions, AVAudioSessionCategoryPlayback, AVAudioSessionModeSpokenAudio};
        // SAFETY: 读系统框架导出的常量（只读，进程内一直有效）
        let (Some(category), Some(mode)) = (unsafe { AVAudioSessionCategoryPlayback }, unsafe { AVAudioSessionModeSpokenAudio }) else { return;
        };
        // SAFETY: 取单例、设类别都是线程安全的类方法 / 实例方法，参数是上面取到的系统常量
        let r = unsafe { AVAudioSession::sharedInstance().setCategory_mode_options_error(category, mode, AVAudioSessionCategoryOptions::DuckOthers) };
        if let Err(e) = r {
            eprintln!("设置音频会话失败：{e:?}");
        }
    }

    /// 收完整段（mp3 / wav）：边收边看有没有新的命令，被打断就放弃
    fn collect(job: &mut Job, rx: &mpsc::Receiver<Cmd>, pending: &mut Option<Cmd>) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        loop {
            let (n, fin) = job.cons.get_mut().with_readable(|a, b, fin| {
                out.extend_from_slice(a);
                out.extend_from_slice(b);
                (a.len() + b.len(), (a.len() + b.len(), fin))
            });
            if fin && n == 0 {
                return match job.cons.get_mut().take_error() {
                    Some(e) => Err(e.to_owned()),
                    None => Ok(out),
                };
            }
            if out.len() > MAX_ENCODED_BYTES {
                // 放掉消费端，网络侧随之取消请求
                return Err(trf("音频太长（超过 {} MB）", &[&(MAX_ENCODED_BYTES >> 20)]));
            }
            if n == 0 {
                match rx.recv_timeout(Duration::from_millis(5)) {
                    Ok(cmd) => {
                        *pending = Some(cmd);
                        return Err("已停止".into());
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => return Err("已停止".into()),
                }
            }
        }
    }

    fn run(rx: mpsc::Receiver<Cmd>) {
        let mut sink: Option<MixerDeviceSink> = None;
        let mut playing: Option<Playing> = None;
        let mut pending: Option<Cmd> = None;
        loop {
            let cmd = match pending.take() {
                Some(c) => c,
                None if playing.is_some() => match rx.recv_timeout(POLL) {
                    Ok(c) => c,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if playing.as_ref().is_some_and(|p| p.player.empty()) {
                            if let Some(p) = playing.take() {
                                p.played_out();
                            }
                        }
                        continue;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                },
                None => match rx.recv() {
                    Ok(c) => c,
                    Err(_) => return,
                },
            };
            if let Some(p) = playing.take() {
                p.finish(Err("已停止".into()));
            }
            let Cmd::Play(mut job) = cmd else { continue };
            // 等响应头期间又来了新命令：这一段不再播
            let kind = match wait_audio_kind(std::mem::replace(&mut job.head, tokio::sync::oneshot::channel().1), job.pcm) {
                Ok(k) => k,
                Err(e) => {
                    let _ = job.events.send(SpeakEvent::Finished(Err(e)));
                    continue;
                }
            };
            if let Ok(next) = rx.try_recv() {
                let _ = job.events.send(SpeakEvent::Finished(Err("已停止".into())));
                pending = Some(next);
                continue;
            }
            let sink = match open_sink(&mut sink) {
                Ok(s) => s,
                Err(e) => {
                    let _ = job.events.send(SpeakEvent::Finished(Err(e)));
                    continue;
                }
            };
            let player = Player::connect_new(sink.mixer());
            let events = job.events.clone();
            let failed: Arc<OnceLock<String>> = Arc::default();
            match kind {
                AudioKind::Pcm => {
                    let src = PcmSource {
                        cons: job.cons,
                        buf: Vec::with_capacity(REFILL_BYTES / 2),
                        pos: 0,
                        carry: None,
                        primed: false,
                        done: false,
                        started: Some((job.t0, job.events.clone())),
                        failed: failed.clone(),
                        progress: Some(job.progress.clone()),
                        played: 0,
                    };
                    job.progress.set_rate(u64::from(PCM_RATE));
                    player.append(src);
                }
                AudioKind::Encoded => {
                    let bytes = match collect(&mut job, &rx, &mut pending) {
                        Ok(b) => b,
                        Err(e) => {
                            let _ = events.send(SpeakEvent::Finished(Err(e)));
                            continue;
                        }
                    };
                    match Decoder::new(Cursor::new(bytes)) {
                        Ok(d) => {
                            let _ = events.send(SpeakEvent::Started(job.t0.elapsed()));
                            let rate = u64::from(d.sample_rate().get()) * u64::from(d.channels().get());
                            job.progress.set_rate(rate);
                            if let Some(t) = d.total_duration() {
                                job.progress.set_total(((t.as_secs_f64() * rate as f64) as u64).max(1));
                            }
                            player.append(Counted { inner: d, progress: job.progress.clone(), pending: 0 });
                        }
                        Err(e) => {
                            let _ = events.send(SpeakEvent::Finished(Err(trf("无法解码音频：{}", &[&e]))));
                            continue;
                        }
                    }
                }
            }
            playing = Some(Playing { player, events, failed, progress: job.progress.clone() });
        }
    }

    impl Speaker {
        pub(crate) fn new() -> Self {
            let (tx, rx) = mpsc::channel();
            let ok = thread::Builder::new().name("silky_audio".into()).spawn(move || run(rx)).is_ok();
            Self { tx: ok.then_some(tx) }
        }

        pub(crate) fn play(&self, job: Job) {
            match &self.tx {
                Some(tx) => {
                    if let Err(mpsc::SendError(Cmd::Play(job))) = tx.send(Cmd::Play(job)) {
                        let _ = job.events.send(SpeakEvent::Finished(Err(tr("音频线程已退出").into())));
                    }
                }
                None => {
                    let _ = job.events.send(SpeakEvent::Finished(Err(tr("音频线程启动失败").into())));
                }
            }
        }

        pub(crate) fn stop(&self) {
            if let Some(tx) = &self.tx {
                let _ = tx.send(Cmd::Stop);
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use stream_pipe::spsc::byte_spsc_channel;

        #[test]
        fn pcm_source_primes_then_converts_and_pads_underruns() {
            let (mut prod, cons) = byte_spsc_channel(|| {});
            let (tx, mut rx) = tmpsc::unbounded_channel();
            let mut src = PcmSource {
                cons: cons.into_send(),
                buf: Vec::new(),
                pos: 0,
                carry: None,
                primed: false,
                done: false,
                started: Some((Instant::now(), tx)),
                failed: Arc::default(),
                progress: None,
                played: 0,
            };
            // 不够 0.15s：先出静音，不算开始
            assert_eq!(prod.write(&[0x00, 0x40]), 2);
            prod.publish();
            assert_eq!(src.next(), Some(0.0));
            assert!(rx.try_recv().is_err());
            // 攒够后按 s16le 换算，奇数字节跨块拼回
            // 奇数个字节：最后一个 0x80 落单
            let mut data = vec![0u8; PRIME_BYTES + 1];
            data[PRIME_BYTES] = 0x80;
            assert_eq!(prod.write(&data), data.len());
            prod.publish();
            assert_eq!(src.next(), Some(0.5), "0x4000 = 0.5");
            assert!(matches!(rx.try_recv(), Ok(SpeakEvent::Started(_))));
            for _ in 0..PRIME_BYTES / 2 {
                src.next();
            }
            // 最后落单的 0x80 等下一个字节
            assert_eq!(prod.write(&[0xff]), 1);
            prod.finish();
            let last = src.by_ref().last();
            assert_eq!(last, Some(f32::from(i16::from_le_bytes([0x80, 0xff])) / 32768.0));
            assert!(src.failed.get().is_none(), "正常结束");
        }

        /// 连接中途断开：已收到的照常放完，结束时报成失败，而不是当作播放成功
        #[test]
        fn pcm_source_reports_a_stream_error_after_playing_what_arrived() {
            let (mut prod, cons) = byte_spsc_channel(|| {});
            let failed: Arc<OnceLock<String>> = Arc::default();
            let mut src = PcmSource {
                cons: cons.into_send(),
                buf: Vec::new(),
                pos: 0,
                carry: None,
                primed: false,
                done: false,
                started: None,
                failed: failed.clone(),
                progress: None,
                played: 0,
            };
            assert_eq!(prod.write(&[0x00, 0x40]), 2);
            prod.finish_with_error("连接被重置");
            assert_eq!(src.next(), Some(0.5), "收尾时不必攒够：已到的先放掉");
            assert_eq!(src.next(), None);
            assert_eq!(failed.get().map(String::as_str), Some("连接被重置"));
        }
    }
}

pub(crate) use imp::{Job, Speaker};

/// 一次朗读的回执：开始出声的延迟与结束，以及播到哪了
pub(crate) struct Speaking {
    pub(crate) events: tmpsc::UnboundedReceiver<SpeakEvent>,
    pub(crate) progress: std::sync::Arc<Progress>,
}

impl Speaking {
    pub(crate) fn new() -> (tmpsc::UnboundedSender<SpeakEvent>, Self) {
        let (tx, rx) = tmpsc::unbounded_channel();
        (tx, Self { events: rx, progress: std::sync::Arc::default() })
    }
}
