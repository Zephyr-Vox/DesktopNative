//! Executor-agnostic async channels and future aliases bridging Runtime threads to GPUI.
//!
//! Implemented strictly with `std::sync` and `std::task::Waker` so neither `src/runtime` nor
//! `src/mock` depends on `gpui-kit` or a specific async runtime (`smol` vs `tokio`). Any OS
//! thread (Tokio worker, AudioKit callback, tray thread, or `MockRuntime` scheduler) can push
//! events or latest-only telemetry and immediately wake GPUI's foreground event loop.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

/// Heap-allocated `Send` future returned by [`crate::runtime::ClientRuntime`] async RPC methods.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

// ---------------------------------------------------------------------------
// Ordered Reliable Event Channel (`EventSender` / `EventReceiver`)
// ---------------------------------------------------------------------------

struct EventQueue<T> {
    items: VecDeque<T>,
    waker: Option<Waker>,
    sender_count: usize,
    receiver_alive: bool,
}

/// Multi-producer sender for ordered, reliable runtime-to-UI events.
pub struct EventSender<T> {
    inner: Arc<Mutex<EventQueue<T>>>,
}

impl<T> Clone for EventSender<T> {
    fn clone(&self) -> Self {
        let mut guard = self.inner.lock().expect("event channel mutex poisoned");
        guard.sender_count += 1;
        Self {
            inner: self.inner.clone(),
        }
    }
}

impl<T> Drop for EventSender<T> {
    fn drop(&mut self) {
        let waker = {
            let mut guard = self.inner.lock().expect("event channel mutex poisoned");
            guard.sender_count = guard.sender_count.saturating_sub(1);
            if guard.sender_count == 0 {
                guard.waker.take()
            } else {
                None
            }
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

impl<T> EventSender<T> {
    /// Enqueues `event` without blocking and wakes the waiting receiver if parked.
    ///
    /// Returns `false` if the receiver has already been dropped.
    pub fn send(&self, event: T) -> bool {
        let waker = {
            let mut guard = self.inner.lock().expect("event channel mutex poisoned");
            if !guard.receiver_alive {
                return false;
            }
            guard.items.push_back(event);
            guard.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
        true
    }
}

/// Single-consumer async receiver for ordered runtime-to-UI events.
pub struct EventReceiver<T> {
    inner: Arc<Mutex<EventQueue<T>>>,
}

impl<T> Drop for EventReceiver<T> {
    fn drop(&mut self) {
        let mut guard = self.inner.lock().expect("event channel mutex poisoned");
        guard.receiver_alive = false;
        guard.waker = None;
        guard.items.clear();
    }
}

impl<T> EventReceiver<T> {
    /// Awaits the next queued event, returning `None` once all senders are dropped and drained.
    pub fn recv(&mut self) -> EventRecvFuture<'_, T> {
        EventRecvFuture { receiver: self }
    }

    /// Drains one immediately available event without awaiting.
    #[cfg(test)]
    pub fn try_recv(&mut self) -> Option<T> {
        let mut guard = self.inner.lock().expect("event channel mutex poisoned");
        guard.items.pop_front()
    }
}

/// Future returned by [`EventReceiver::recv`].
pub struct EventRecvFuture<'a, T> {
    receiver: &'a mut EventReceiver<T>,
}

impl<T> Future for EventRecvFuture<'_, T> {
    type Output = Option<T>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut guard = self
            .receiver
            .inner
            .lock()
            .expect("event channel mutex poisoned");
        if let Some(item) = guard.items.pop_front() {
            return Poll::Ready(Some(item));
        }
        if guard.sender_count == 0 {
            return Poll::Ready(None);
        }
        guard.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

/// Creates a new unbounded, ordered async event channel pair.
pub fn event_channel<T>() -> (EventSender<T>, EventReceiver<T>) {
    let inner = Arc::new(Mutex::new(EventQueue {
        items: VecDeque::new(),
        waker: None,
        sender_count: 1,
        receiver_alive: true,
    }));
    (
        EventSender {
            inner: inner.clone(),
        },
        EventReceiver { inner },
    )
}

// ---------------------------------------------------------------------------
// Latest-Only Droppable Telemetry Channel (`WatchSender` / `WatchReceiver`)
// ---------------------------------------------------------------------------

struct WatchState<T> {
    value: T,
    version: u64,
    waker: Option<Waker>,
    sender_count: usize,
}

/// Multi-producer sender for latest-only droppable telemetry snapshots.
///
/// Overwrites any unread previous value in place so high-frequency producers (such as 30Hz
/// speaking indicators or `voice.stats`) can never accumulate backlog in the UI thread.
pub struct WatchSender<T> {
    inner: Arc<Mutex<WatchState<T>>>,
}

impl<T> Clone for WatchSender<T> {
    fn clone(&self) -> Self {
        let mut guard = self.inner.lock().expect("watch channel mutex poisoned");
        guard.sender_count += 1;
        Self {
            inner: self.inner.clone(),
        }
    }
}

impl<T> Drop for WatchSender<T> {
    fn drop(&mut self) {
        let waker = {
            let mut guard = self.inner.lock().expect("watch channel mutex poisoned");
            guard.sender_count = guard.sender_count.saturating_sub(1);
            if guard.sender_count == 0 {
                guard.waker.take()
            } else {
                None
            }
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

impl<T> WatchSender<T> {
    /// Replaces the stored value, increments its version, and wakes the receiver if waiting.
    pub fn send_replace(&self, value: T) {
        let waker = {
            let mut guard = self.inner.lock().expect("watch channel mutex poisoned");
            guard.value = value;
            guard.version = guard.version.wrapping_add(1);
            guard.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

/// Async receiver observing the latest value published by [`WatchSender`].
pub struct WatchReceiver<T> {
    inner: Arc<Mutex<WatchState<T>>>,
    seen_version: u64,
}

impl<T: Clone> WatchReceiver<T> {
    /// Returns a clone of the current value without marking it changed.
    pub fn borrow_cloned(&self) -> T {
        let guard = self.inner.lock().expect("watch channel mutex poisoned");
        guard.value.clone()
    }

    /// Awaits until a newer version is published and returns a clone of that latest value,
    /// or `None` when all senders have been dropped with no unread update.
    pub fn changed(&mut self) -> WatchChangedFuture<'_, T> {
        WatchChangedFuture { receiver: self }
    }
}

/// Future returned by [`WatchReceiver::changed`].
pub struct WatchChangedFuture<'a, T> {
    receiver: &'a mut WatchReceiver<T>,
}

impl<T: Clone> Future for WatchChangedFuture<'_, T> {
    type Output = Option<T>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut guard = self
            .receiver
            .inner
            .lock()
            .expect("watch channel mutex poisoned");
        if guard.version != self.receiver.seen_version {
            let version = guard.version;
            let value = guard.value.clone();
            drop(guard);
            self.receiver.seen_version = version;
            return Poll::Ready(Some(value));
        }
        if guard.sender_count == 0 {
            return Poll::Ready(None);
        }
        guard.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

/// Creates a new latest-only async watch channel initialized to `initial`.
pub fn watch_channel<T>(initial: T) -> (WatchSender<T>, WatchReceiver<T>) {
    let inner = Arc::new(Mutex::new(WatchState {
        value: initial,
        version: 0,
        waker: None,
        sender_count: 1,
    }));
    (
        WatchSender {
            inner: inner.clone(),
        },
        WatchReceiver {
            inner,
            seen_version: 0,
        },
    )
}

// ---------------------------------------------------------------------------
// Async Oneshot Channel (`oneshot`) for Runtime Async RPC Replies
// ---------------------------------------------------------------------------

struct OneshotState<T> {
    value: Option<T>,
    closed: bool,
    waker: Option<Waker>,
}

/// Single-use sender delivering the completion value of an asynchronous runtime RPC.
pub struct OneshotSender<T> {
    inner: Arc<Mutex<OneshotState<T>>>,
}

impl<T> Drop for OneshotSender<T> {
    fn drop(&mut self) {
        let waker = {
            let mut guard = self.inner.lock().expect("oneshot mutex poisoned");
            guard.closed = true;
            guard.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

impl<T> OneshotSender<T> {
    /// Completes the oneshot with `value` and wakes the awaiting future.
    pub fn send(self, value: T) {
        let waker = {
            let mut guard = self.inner.lock().expect("oneshot mutex poisoned");
            guard.value = Some(value);
            guard.closed = true;
            guard.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

/// Future resolving to `Some(T)` when completed, or `None` if the sender was dropped.
pub struct OneshotReceiver<T> {
    inner: Arc<Mutex<OneshotState<T>>>,
}

impl<T> Future for OneshotReceiver<T> {
    type Output = Option<T>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut guard = self.inner.lock().expect("oneshot mutex poisoned");
        if let Some(value) = guard.value.take() {
            return Poll::Ready(Some(value));
        }
        if guard.closed {
            return Poll::Ready(None);
        }
        guard.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

/// Creates a single-shot async completion channel.
pub fn oneshot<T>() -> (OneshotSender<T>, OneshotReceiver<T>) {
    let inner = Arc::new(Mutex::new(OneshotState {
        value: None,
        closed: false,
        waker: None,
    }));
    (
        OneshotSender {
            inner: inner.clone(),
        },
        OneshotReceiver { inner },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::task::Wake;
    use std::thread;

    struct ThreadUnparkWaker(thread::Thread);
    impl Wake for ThreadUnparkWaker {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
        fn wake_by_ref(self: &Arc<Self>) {
            self.0.unpark();
        }
    }

    fn block_on<F: Future>(fut: F) -> F::Output {
        let mut fut = std::pin::pin!(fut);
        let waker = Waker::from(Arc::new(ThreadUnparkWaker(thread::current())));
        let mut cx = Context::from_waker(&waker);
        loop {
            match fut.as_mut().poll(&mut cx) {
                Poll::Ready(out) => return out,
                Poll::Pending => thread::park(),
            }
        }
    }

    #[test]
    fn event_channel_preserves_order_and_closes_when_senders_drop() {
        let (tx, mut rx) = event_channel::<u32>();
        let tx2 = tx.clone();
        let producer = thread::spawn(move || {
            for i in 1..=5 {
                assert!(tx.send(i));
            }
            drop(tx);
            assert!(tx2.send(6));
        });

        let mut received = Vec::new();
        while let Some(v) = block_on(rx.recv()) {
            received.push(v);
        }
        producer.join().unwrap();
        assert_eq!(received, vec![1, 2, 3, 4, 5, 6]);
        assert_eq!(rx.try_recv(), None);
    }

    #[test]
    fn watch_channel_coalesces_intermediate_updates_to_latest() {
        let (tx, mut rx) = watch_channel(0_u32);
        assert_eq!(rx.borrow_cloned(), 0);

        // Rapid overwrites before any poll collapse into the latest value.
        tx.send_replace(1);
        tx.send_replace(2);
        tx.send_replace(42);
        assert_eq!(block_on(rx.changed()), Some(42));

        let producer = thread::spawn(move || {
            tx.send_replace(99);
        });
        assert_eq!(block_on(rx.changed()), Some(99));
        producer.join().unwrap();
        // All senders dropped with no newer update -> closes cleanly.
        assert_eq!(block_on(rx.changed()), None);
    }

    #[test]
    fn oneshot_completes_across_threads() {
        let (tx, rx) = oneshot::<&'static str>();
        let worker = thread::spawn(move || tx.send("done"));
        assert_eq!(block_on(rx), Some("done"));
        worker.join().unwrap();
    }
}
