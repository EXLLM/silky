//! 单生产者/单消费者字节环：网络线程写，UI 线程读。
//!
//! 消费端以 `thread::park` 休眠、生产端 `unpark` 唤醒；生产端在环满时异步等待（`Notify`）。
//! 双方的“置标志 → SeqCst fence → 读对方状态”构成 Dekker 式握手，保证不丢唤醒。

use std::{
    cell::UnsafeCell,
    marker::PhantomData,
    mem::MaybeUninit,
    ptr, slice,
    sync::{
        Arc, OnceLock,
        atomic::{
            AtomicBool, AtomicUsize,
            Ordering::{Acquire, Relaxed, Release, SeqCst},
            fence,
        },
    },
    thread::{self, Thread},
};

use crossbeam_utils::CachePadded;
use tokio::sync::Notify;

pub const RING_CAP: usize = 1 << 16;
const RING_MASK: usize = RING_CAP - 1;
const _: () = assert!(RING_CAP.is_power_of_two(), "RING_CAP 必须是 2 的幂");

struct ConsSide {
    head: AtomicUsize,
    gone: AtomicBool,
}

struct ProdSide {
    tail: AtomicUsize,
    done: AtomicBool,
}

struct Handshake {
    cons_parked: AtomicBool,
    wake_consumer: Box<dyn Fn() + Send + Sync>,
}

struct Backpressure {
    prod_waiting: AtomicBool,
    space: Notify,
    /// 消费端离线时 `notify_waiters`：与 `space` 分开，避免和 `write_all` 抢同一个 `notify_one` 唤醒
    gone: Notify,
}

struct SharedRing {
    cons: CachePadded<ConsSide>,
    prod: CachePadded<ProdSide>,
    hs: CachePadded<Handshake>,
    bp: CachePadded<Backpressure>,
    error: OnceLock<String>,
    // 直接堆分配：原先 `UnsafeCell<[MaybeUninit<u8>; RING_CAP]>` 会先在栈上构造整块数组再移入 Arc，
    // RING_CAP 稍大（或 debug 构建）就会栈溢出。
    buf: Box<[UnsafeCell<MaybeUninit<u8>>]>,
}

unsafe impl Send for SharedRing {}
unsafe impl Sync for SharedRing {}

/// 若 `flag` 为 true 则清零并返回 true。先做只读检查，避免每次都以 RMW 独占缓存行。
#[inline(always)]
fn take_flag(flag: &AtomicBool) -> bool {
    flag.load(Relaxed) && flag.swap(false, Relaxed)
}

pub fn byte_spsc_channel<F>(wake_consumer: F) -> (BytesProducer, BytesConsumer)
where
    F: Fn() + Send + Sync + 'static,
{
    let ring = Arc::new(SharedRing {
        cons: CachePadded::new(ConsSide {
            head: AtomicUsize::new(0),
            gone: AtomicBool::new(false),
        }),
        prod: CachePadded::new(ProdSide {
            tail: AtomicUsize::new(0),
            done: AtomicBool::new(false),
        }),
        hs: CachePadded::new(Handshake {
            cons_parked: AtomicBool::new(false),
            wake_consumer: Box::new(wake_consumer),
        }),
        bp: CachePadded::new(Backpressure {
            prod_waiting: AtomicBool::new(false),
            space: Notify::new(),
            gone: Notify::new(),
        }),
        error: OnceLock::new(),
        buf: std::iter::repeat_with(|| UnsafeCell::new(MaybeUninit::uninit()))
            .take(RING_CAP)
            .collect(),
    });
    let base = UnsafeCell::raw_get(ring.buf.as_ptr()).cast::<u8>();

    (
        BytesProducer {
            ring: ring.clone(),
            base,
            tail: 0,
            head_cache: 0,
            dirty: false,
            closed: false,
        },
        BytesConsumer {
            ring,
            base,
            head: 0,
            tail_cache: 0,
            _not_send: PhantomData,
        },
    )
}

pub fn byte_spsc_channel_for_thread(t: Thread) -> (BytesProducer, BytesConsumer) {
    byte_spsc_channel(move || t.unpark())
}

pub struct BytesProducer {
    ring: Arc<SharedRing>,
    base: *mut u8,
    tail: usize,
    head_cache: usize,
    dirty: bool,
    closed: bool,
}

unsafe impl Send for BytesProducer {}

impl BytesProducer {
    #[inline(always)]
    fn free_fast(&self) -> usize {
        let used = self.tail.wrapping_sub(self.head_cache);
        assert!(used <= RING_CAP, "SPSC 环水位损坏: 已用空间超出容量");
        RING_CAP - used
    }

    #[inline]
    fn refresh_free(&mut self) -> usize {
        self.publish();
        self.head_cache = self.ring.cons.head.load(Acquire);
        self.free_fast()
    }

    #[inline]
    #[must_use = "write 返回实际写入字节数，调用方应检查是否 < src.len()"]
    pub fn write(&mut self, src: &[u8]) -> usize {
        if self.closed || src.is_empty() {
            return 0;
        }
        let mut free = self.free_fast();
        if free < src.len() {
            free = self.refresh_free();
            if free == 0 {
                return 0;
            }
        }
        let n = src.len().min(free);
        let start = self.tail & RING_MASK;
        let first = n.min(RING_CAP - start);

        // SAFETY: [tail, tail+n) 位于消费者已归还的空闲区，消费者此刻不会读取这些字节。
        unsafe {
            ptr::copy_nonoverlapping(src.as_ptr(), self.base.add(start), first);
            if n > first {
                ptr::copy_nonoverlapping(src.as_ptr().add(first), self.base, n - first);
            }
        }
        self.tail = self.tail.wrapping_add(n);
        self.dirty = true;
        n
    }

    #[inline]
    pub fn publish(&mut self) {
        if self.closed || !self.dirty {
            return;
        }
        self.dirty = false;
        self.ring.prod.tail.store(self.tail, Release);
        self.wake_consumer();
    }

    #[inline(always)]
    fn wake_consumer(&self) {
        fence(SeqCst);
        let hs = &self.ring.hs;
        if take_flag(&hs.cons_parked) {
            (hs.wake_consumer)();
        }
    }

    #[inline(always)]
    pub fn consumer_alive(&self) -> bool {
        !self.ring.cons.gone.load(Acquire)
    }

    /// 不借用生产端即可等待消费端离线的句柄：网络侧用它与“等响应头 / 等下一块数据”并发竞速，
    /// UI 放弃这次回复时立即取消请求（HTTP/2、HTTP/3 发 RST，HTTP/1.1 关连接），而不必等到下一块数据到达。
    pub fn watch_consumer(&self) -> ConsumerWatch {
        ConsumerWatch(self.ring.clone())
    }

    #[must_use = "返回 false 表示消费者已离线或流已关闭，调用方必须处理"]
    pub async fn write_all(&mut self, mut src: &[u8]) -> bool {
        if self.closed {
            return false;
        }
        while !src.is_empty() {
            if !self.consumer_alive() {
                return false;
            }
            let n = self.write(src);
            if n != 0 {
                src = &src[n..];
                continue;
            }

            self.publish();
            let bp = &self.ring.bp;
            let notified = bp.space.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            bp.prod_waiting.store(true, Relaxed);
            fence(SeqCst);
            self.head_cache = self.ring.cons.head.load(Acquire);
            if self.free_fast() != 0 || !self.consumer_alive() {
                bp.prod_waiting.store(false, Relaxed);
                continue;
            }
            notified.await;
        }
        self.publish();
        self.consumer_alive()
    }

    pub fn finish(&mut self) {
        if self.closed {
            return;
        }
        self.publish();
        self.ring.prod.done.store(true, Release);
        self.closed = true;
        self.wake_consumer();
    }

    /// 以错误结束流。流已结束时忽略：消费者可能已按“正常结束”收尾，事后补写错误会造成状态不一致。
    pub fn finish_with_error(&mut self, msg: impl Into<String>) {
        if self.closed {
            return;
        }
        let _ = self.ring.error.set(msg.into());
        self.finish();
    }
}

impl Drop for BytesProducer {
    fn drop(&mut self) {
        // 未显式 finish 就被释放（panic 展开、任务被取消、提前 return 等）一律视为异常结束：
        // 否则消费者会把半截数据当作正常完成。
        if !self.closed {
            let msg = if thread::panicking() {
                "网络线程异常终止 (panic)，响应不完整"
            } else {
                "生产端未正常结束即被释放，响应可能不完整"
            };
            let _ = self.ring.error.set(msg.to_owned());
        }
        self.finish();
    }
}

pub struct ConsumerWatch(Arc<SharedRing>);

impl ConsumerWatch {
    pub async fn gone(&self) {
        let ring = &self.0;
        // `notify_waiters` 只唤醒调用前已创建的 `Notified`：先创建再检查标志，不会错过唤醒。
        let notified = ring.bp.gone.notified();
        fence(SeqCst);
        if ring.cons.gone.load(Acquire) {
            return;
        }
        notified.await;
    }
}

pub struct BytesConsumer {
    ring: Arc<SharedRing>,
    base: *const u8,
    head: usize,
    tail_cache: usize,
    _not_send: PhantomData<*const ()>,
}

impl BytesConsumer {
    #[inline]
    fn load_state(&self) -> (usize, bool) {
        // 先读 done 再读 tail：done==true 时保证读到的 tail 已是最终值。
        let fin = self.ring.prod.done.load(Acquire);
        let tail = self.ring.prod.tail.load(Acquire);
        (tail, fin)
    }

    pub fn with_readable<R>(&mut self, f: impl FnOnce(&[u8], &[u8], bool) -> (usize, R)) -> R {
        let (n, r) = {
            let (a, b, fin) = self.readable();
            f(a, b, fin)
        };
        self.consume(n);
        r
    }

    #[inline]
    pub fn readable(&mut self) -> (&[u8], &[u8], bool) {
        let (tail, fin) = self.load_state();
        self.tail_cache = tail;

        let n = tail.wrapping_sub(self.head);
        assert!(n <= RING_CAP, "SPSC 环损坏: 可读长度超容量");

        let start = self.head & RING_MASK;
        let first = n.min(RING_CAP - start);

        // SAFETY: [head, tail) 已由生产者写入并以 Release 发布；在 consume 之前生产者不会覆盖。
        unsafe {
            (
                slice::from_raw_parts(self.base.add(start), first),
                slice::from_raw_parts(self.base, n - first),
                fin,
            )
        }
    }

    #[inline]
    pub fn consume(&mut self, n: usize) {
        if n == 0 {
            return;
        }
        let avail = self.tail_cache.wrapping_sub(self.head);
        assert!(
            avail <= RING_CAP && n <= avail,
            "consume({n}) 越过已观测数据边界 (当前可用: {avail})，请先调用 readable()"
        );

        self.head = self.head.wrapping_add(n);
        self.ring.cons.head.store(self.head, Release);
        fence(SeqCst);
        let bp = &self.ring.bp;
        if take_flag(&bp.prod_waiting) {
            bp.space.notify_one();
        }
    }

    #[inline]
    pub fn is_idle(&self) -> bool {
        let (tail, fin) = self.load_state();
        tail == self.head && !fin
    }

    #[inline]
    pub fn arm_wake(&mut self) -> bool {
        let hs = &self.ring.hs;
        hs.cons_parked.store(true, Relaxed);
        fence(SeqCst);

        let idle = self.is_idle();
        if !idle {
            hs.cons_parked.store(false, Relaxed);
        }
        idle
    }

    #[inline]
    pub fn disarm_wake(&self) {
        self.ring.hs.cons_parked.store(false, Relaxed);
    }

    pub fn take_error(&self) -> Option<&str> {
        self.ring.error.get().map(String::as_str)
    }
}

/// 可以整个移交给另一个线程（如音频回调线程）的消费端
pub struct SendConsumer(BytesConsumer);

// SAFETY: BytesConsumer 标成 !Send 只是保守起见：与生产端共享的状态都在 Arc<SharedRing> 里、经原子量同步，
// 自身的字段（head、tail_cache、指向环缓冲的 base）只由持有者读写。整体移交给另一个线程后仍然只有一个消费者，
// 单生产者 / 单消费者的约束不变；SharedRing 本身是 Send + Sync，唤醒回调要求 Send + Sync
unsafe impl Send for SendConsumer {}

impl SendConsumer {
    pub fn get_mut(&mut self) -> &mut BytesConsumer {
        &mut self.0
    }
}

impl BytesConsumer {
    /// 转成可以移交给另一个线程的消费端（之后只能在那个线程上使用）
    pub fn into_send(self) -> SendConsumer {
        SendConsumer(self)
    }
}

impl Drop for BytesConsumer {
    fn drop(&mut self) {
        self.ring.cons.gone.store(true, Release);
        fence(SeqCst);
        self.ring.bp.space.notify_one();
        self.ring.bp.gone.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    #[test]
    fn ring_wraparound_integrity() {
        let (mut p, mut c) = byte_spsc_channel(|| {});
        let data: Vec<u8> = (0..RING_CAP * 3 + 123).map(|i| (i * 31) as u8).collect();
        let mut out = Vec::new();
        let mut off = 0;
        while off < data.len() {
            off += p.write(&data[off..(off + 5000).min(data.len())]);
            p.publish();
            let (a, b, _) = c.readable();
            out.extend_from_slice(a);
            out.extend_from_slice(b);
            let n = a.len() + b.len();
            c.consume(n);
        }
        assert_eq!(out, data);
    }

    #[test]
    fn ring_cross_thread_backpressure() {
        let (mut p, mut c) = byte_spsc_channel(|| {});
        let data: Vec<u8> = (0..RING_CAP * 8 + 7).map(|i| (i * 131 + 7) as u8).collect();
        let expect = data.clone();
        let h = thread::spawn(move || {
            rt().block_on(async {
                for ch in data.chunks(3001) {
                    assert!(p.write_all(ch).await);
                }
            });
            p.finish();
        });
        let mut out = Vec::new();
        loop {
            let fin = c.with_readable(|a, b, fin| {
                out.extend_from_slice(a);
                out.extend_from_slice(b);
                (a.len() + b.len(), fin)
            });
            if fin && c.readable().0.is_empty() {
                break;
            }
            thread::yield_now();
        }
        h.join().unwrap();
        assert_eq!(out, expect);
        assert!(c.take_error().is_none());
    }

    #[test]
    fn consumer_drop_unblocks_producer() {
        let (mut p, c) = byte_spsc_channel(|| {});
        let h = thread::spawn(move || {
            let big = vec![0u8; RING_CAP * 2];
            rt().block_on(p.write_all(&big))
        });
        thread::sleep(Duration::from_millis(20));
        drop(c);
        assert!(
            !h.join().unwrap(),
            "消费者离线后 write_all 应返回 false 而非永久阻塞"
        );
    }

    #[test]
    fn producer_dropped_without_finish_reports_error() {
        let (mut p, mut c) = byte_spsc_channel(|| {});
        let _ = p.write(b"half");
        drop(p);
        let (a, _, fin) = c.readable();
        assert!(fin && a == b"half");
        assert!(
            c.take_error().is_some(),
            "未 finish 的生产端被释放不应被当作正常完成"
        );
    }

    #[test]
    fn producer_panic_reports_error() {
        let (p, c) = byte_spsc_channel(|| {});
        let r = thread::spawn(move || {
            let mut p = p;
            let _ = p.write(b"partial");
            panic!("boom");
        })
        .join();
        assert!(r.is_err());
        assert!(c.take_error().is_some_and(|e| e.contains("panic")));
    }

    #[test]
    fn finish_with_error_after_finish_is_ignored() {
        let (mut p, c) = byte_spsc_channel(|| {});
        p.finish();
        p.finish_with_error("late");
        drop(p);
        assert!(c.take_error().is_none());
    }

    #[test]
    #[should_panic(expected = "越过已观测数据边界")]
    fn consume_beyond_readable_panics() {
        let (_p, mut c) = byte_spsc_channel(|| {});
        c.consume(1);
    }

    #[test]
    fn consumer_watch_fires_on_drop() {
        let (p, c) = byte_spsc_channel(|| {});
        let watch = p.watch_consumer();
        let h = thread::spawn(move || {
            rt().block_on(async {
                tokio::time::timeout(Duration::from_secs(5), watch.gone()).await.is_ok()
            })
        });
        thread::sleep(Duration::from_millis(20));
        drop(c);
        assert!(h.join().unwrap(), "消费端离线后 gone() 应立即返回");
        // 已离线时立即返回
        assert!(rt().block_on(async {
            tokio::time::timeout(Duration::from_millis(100), p.watch_consumer().gone())
                .await
                .is_ok()
        }));
    }

    #[test]
    fn write_after_finish_is_noop() {
        let (mut p, mut c) = byte_spsc_channel(|| {});
        p.finish();
        assert_eq!(p.write(b"abc"), 0);
        let (a, b, fin) = c.readable();
        assert!(a.is_empty() && b.is_empty() && fin);
    }

    #[test]
    fn wake_callback_fires_after_arm() {
        use std::sync::atomic::AtomicUsize;
        let hits = Arc::new(AtomicUsize::new(0));
        let h2 = hits.clone();
        let (mut p, mut c) = byte_spsc_channel(move || {
            h2.fetch_add(1, SeqCst);
        });
        assert!(c.arm_wake());
        let _ = p.write(b"x");
        p.publish();
        assert_eq!(hits.load(SeqCst), 1);
        // 未 arm 时不应调用唤醒回调。
        let _ = p.write(b"y");
        p.publish();
        assert_eq!(hits.load(SeqCst), 1);
        assert!(!c.arm_wake(), "有未读数据时不应进入休眠");
    }
}
