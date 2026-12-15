//! 任务执行：主线程（前台）任务队列、后台线程池、定时器。
//!
//! 前台任务只在主线程上轮询：唤醒时把 Runnable 放进队列，再叫醒平台的事件循环（见 Platform::wake），
//! 事件循环在不持有 Rt 借用的时候调用 [`LocalExecutor::run_pending`]。所以前台任务里投递的工作能当场拿到世界。

use std::collections::{BinaryHeap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::task::{Context, Poll, Waker};
use std::thread;
use std::time::{Duration, Instant};

use async_task::Runnable;

/// 可等待的任务。丢弃即取消；调用 detach 让它继续跑完
#[must_use]
pub struct Task<T>(async_task::Task<T>);

impl<T> Task<T> {
    pub fn detach(self) {
        self.0.detach();
    }
}

impl<T> Future for Task<T> {
    type Output = T;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<T> {
        Pin::new(&mut self.0).poll(cx)
    }
}

/// 叫醒主线程事件循环的回调（平台提供）
pub(crate) type Wake = Arc<dyn Fn() + Send + Sync>;

struct FgQueue {
    runnables: Mutex<VecDeque<Runnable>>,
    /// 已经叫醒过、事件循环还没来处理：避免每个唤醒都往平台发一次消息
    woken: AtomicBool,
    wake: Mutex<Option<Wake>>,
}

/// 主线程上的任务（不要求 Send）
#[derive(Clone)]
pub struct LocalExecutor {
    queue: Arc<FgQueue>,
    /// 只能在创建它的线程上使用
    _not_send: std::marker::PhantomData<std::rc::Rc<()>>,
}

impl LocalExecutor {
    pub(crate) fn new() -> Self {
        Self {
            queue: Arc::new(FgQueue { runnables: Mutex::new(VecDeque::new()), woken: AtomicBool::new(false), wake: Mutex::new(None) }),
            _not_send: std::marker::PhantomData,
        }
    }

    pub(crate) fn set_wake(&self, wake: Wake) {
        *self.queue.wake.lock().unwrap_or_else(PoisonError::into_inner) = Some(wake);
    }

    pub fn spawn<R: 'static>(&self, future: impl Future<Output = R> + 'static) -> Task<R> {
        let queue = self.queue.clone();
        let schedule = move |r: Runnable| {
            queue.runnables.lock().unwrap_or_else(PoisonError::into_inner).push_back(r);
            if !queue.woken.swap(true, Ordering::AcqRel)
                && let Some(w) = queue.wake.lock().unwrap_or_else(PoisonError::into_inner).as_ref()
            {
                w();
            }
        };
        let (runnable, task) = async_task::spawn_local(future, schedule);
        runnable.schedule();
        Task(task)
    }

    /// 跑完此刻排着的任务（以及它们运行中新排进来的，至多跑一定时间，免得饿死事件处理）。
    /// 只能在不持有 Rt 借用时调用
    pub(crate) fn run_pending(&self) {
        if !self.queue.woken.load(Ordering::Acquire) || !self.queue.woken.swap(false, Ordering::AcqRel) {
            return;
        }
        let deadline = crate::frame_clock::wall_now() + Duration::from_millis(8);
        loop {
            let next = self.queue.runnables.lock().unwrap_or_else(PoisonError::into_inner).pop_front();
            let Some(r) = next else { break };
            r.run();
            if crate::frame_clock::wall_now() > deadline {
                // 剩下的下一轮再跑：重新叫醒事件循环
                if !self.queue.runnables.lock().unwrap_or_else(PoisonError::into_inner).is_empty()
                    && !self.queue.woken.swap(true, Ordering::AcqRel)
                    && let Some(w) = self.queue.wake.lock().unwrap_or_else(PoisonError::into_inner).as_ref()
                {
                    w();
                }
                break;
            }
        }
    }
}

struct BgPool {
    queue: Mutex<VecDeque<Runnable>>,
    ready: Condvar,
}

/// 后台线程池
#[derive(Clone)]
pub struct ThreadPool {
    pool: Arc<BgPool>,
}

impl ThreadPool {
    pub(crate) fn new() -> Self {
        static POOL: OnceLock<Arc<BgPool>> = OnceLock::new();
        let pool = POOL
            .get_or_init(|| {
                let pool = Arc::new(BgPool { queue: Mutex::new(VecDeque::new()), ready: Condvar::new() });
                let n = thread::available_parallelism().map_or(2, |n| n.get()).clamp(2, 6);
                for i in 0..n {
                    let pool = pool.clone();
                    let _ = thread::Builder::new().name(format!("silky_bg{i}")).spawn(move || loop {
                        let r = {
                            let mut q = pool.queue.lock().unwrap_or_else(PoisonError::into_inner);
                            loop {
                                if let Some(r) = q.pop_front() {
                                    break r;
                                }
                                q = pool.ready.wait(q).unwrap_or_else(PoisonError::into_inner);
                            }
                        };
                        r.run();
                    });
                }
                pool
            })
            .clone();
        Self { pool }
    }

    pub fn spawn<R: Send + 'static>(&self, future: impl Future<Output = R> + Send + 'static) -> Task<R> {
        let pool = self.pool.clone();
        let schedule = move |r: Runnable| {
            pool.queue.lock().unwrap_or_else(PoisonError::into_inner).push_back(r);
            pool.ready.notify_one();
        };
        let (runnable, task) = async_task::spawn(future, schedule);
        runnable.schedule();
        Task(task)
    }
}

/// 在当前线程上阻塞地跑完一个 future
pub fn block_on<R>(future: impl Future<Output = R>) -> R {
    struct ThreadWaker(thread::Thread);
    impl std::task::Wake for ThreadWaker {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(ThreadWaker(thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    loop {
        if let Poll::Ready(v) = future.as_mut().poll(&mut cx) {
            return v;
        }
        thread::park();
    }
}

struct TimerEntry {
    at: Instant,
    state: Arc<TimerState>,
}

impl PartialEq for TimerEntry {
    fn eq(&self, o: &Self) -> bool {
        self.at == o.at
    }
}
impl Eq for TimerEntry {}
impl PartialOrd for TimerEntry {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for TimerEntry {
    // 小顶堆：最早到期的在堆顶
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        o.at.cmp(&self.at)
    }
}

#[derive(Default)]
struct TimerState {
    fired: AtomicBool,
    cancelled: AtomicBool,
    waker: Mutex<Option<Waker>>,
}

struct TimerWheel {
    heap: Mutex<BinaryHeap<TimerEntry>>,
    changed: Condvar,
    cancelled: std::sync::atomic::AtomicUsize,
}

/// Windows 上条件变量的超时按系统时钟一跳 15.6 ms 计：要等 32 ms 的定时器 47 ms 才醒，隔着定时器重放的帧
/// （天空、视频背景、慢设备上的水波）一会儿两个刷新周期、一会儿三个，30 帧的视频只剩 21 帧。
/// 离到期不到这么久时改用 thread::sleep（Windows 10 1803 起是高精度的可等待计时器，不必调高整个系统的时钟频率）；
/// 前面那段长的仍等在条件变量上，新登记的更早的定时器照样能把它叫醒。别的平台的超时本来就准
#[cfg(windows)]
const COARSE_WAIT: Duration = Duration::from_millis(20);
#[cfg(not(windows))]
const COARSE_WAIT: Duration = Duration::ZERO;

fn wheel() -> &'static TimerWheel {
    static WHEEL: OnceLock<&'static TimerWheel> = OnceLock::new();
    WHEEL.get_or_init(|| {
        let w: &'static TimerWheel = Box::leak(Box::new(TimerWheel {
            heap: Mutex::new(BinaryHeap::new()),
            changed: Condvar::new(),
            cancelled: std::sync::atomic::AtomicUsize::new(0),
        }));
        let _ = thread::Builder::new().name("silky_timer".into()).spawn(move || {
            let mut heap = w.heap.lock().unwrap_or_else(PoisonError::into_inner);
            let mut ready: Vec<Waker> = Vec::new();
            loop {
                let now = Instant::now();
                while heap.peek().is_some_and(|e| e.at <= now || e.state.cancelled.load(Ordering::Acquire)) {
                    let e = heap.pop().expect("peeked");
                    if e.state.cancelled.load(Ordering::Acquire) {
                        continue;
                    }
                    e.state.fired.store(true, Ordering::Release);
                    if let Some(waker) = e.state.waker.lock().unwrap_or_else(PoisonError::into_inner).take() {
                        ready.push(waker);
                    }
                }
                if !ready.is_empty() {
                    drop(heap);
                    for waker in ready.drain(..) {
                        waker.wake();
                    }
                    heap = w.heap.lock().unwrap_or_else(PoisonError::into_inner);
                    continue;
                }
                if heap.len() > 64 && w.cancelled.load(Ordering::Relaxed) >= 32 {
                    w.cancelled.store(0, Ordering::Relaxed);
                    heap.retain(|e| !e.state.cancelled.load(Ordering::Acquire));
                }
                while heap.peek().is_some_and(|e| e.state.cancelled.load(Ordering::Acquire)) {
                    heap.pop();
                }
                heap = match heap.peek().map(|e| e.at.saturating_duration_since(now)) {
                    // 睡的这一小会儿里新登记的更早的定时器要等它睡完（晚不过 COARSE_WAIT，原来按一跳 15.6 ms 计时也差不多），醒来后照常把到期的都放掉
                    Some(left) if left <= COARSE_WAIT => {
                        drop(heap);
                        thread::sleep(left);
                        w.heap.lock().unwrap_or_else(PoisonError::into_inner)
                    }
                    Some(left) => w.changed.wait_timeout(heap, left - COARSE_WAIT).unwrap_or_else(PoisonError::into_inner).0,
                    None => w.changed.wait(heap).unwrap_or_else(PoisonError::into_inner),
                };
            }
        });
        w
    })
}

/// 到点完成的 future
pub struct Timer {
    state: Arc<TimerState>,
    at: Instant,
    registered: bool,
    in_wheel: bool,
}

impl Timer {
    pub fn at(at: Instant) -> Self {
        Self { state: Arc::new(TimerState::default()), at, registered: false, in_wheel: false }
    }
    pub fn after(d: Duration) -> Self {
        Self::at(crate::frame_clock::wall_now() + d)
    }
}

impl Future for Timer {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.state.fired.load(Ordering::Acquire) || crate::frame_clock::wall_now() >= self.at {
            return Poll::Ready(());
        }
        *self.state.waker.lock().unwrap_or_else(PoisonError::into_inner) = Some(cx.waker().clone());
        if !self.registered {
            self.registered = true;
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            if crate::platform::headless::virtual_time().is_some() {
                let state = Arc::downgrade(&self.state);
                crate::platform::headless::virtual_timer(self.at, move || {
                    if let Some(state) = state.upgrade() {
                        state.fired.store(true, Ordering::Release);
                        if let Some(waker) = state.waker.lock().unwrap_or_else(PoisonError::into_inner).take() {
                            waker.wake();
                        }
                    }
                });
                return Poll::Pending;
            }
            self.in_wheel = true;
            let w = wheel();
            w.heap.lock().unwrap_or_else(PoisonError::into_inner).push(TimerEntry { at: self.at, state: self.state.clone() });
            w.changed.notify_one();
        }
        // 登记 waker 与到期之间可能刚好错过
        if self.state.fired.load(Ordering::Acquire) {
            return Poll::Ready(());
        }
        Poll::Pending
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        if self.registered && !self.state.fired.load(Ordering::Acquire) {
            self.state.cancelled.store(true, Ordering::Release);
            *self.state.waker.lock().unwrap_or_else(PoisonError::into_inner) = None;
            if self.in_wheel {
                wheel().cancelled.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timer_fires() {
        let t0 = Instant::now();
        block_on(Timer::after(Duration::from_millis(20)));
        assert!(t0.elapsed() >= Duration::from_millis(20));
    }

    #[test]
    fn background_spawn_runs() {
        let bg = ThreadPool::new();
        let v = block_on(bg.spawn(async { 21 * 2 }));
        assert_eq!(v, 42);
    }
}
