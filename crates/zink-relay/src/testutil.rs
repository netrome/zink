//! Shared test helpers. Test-only — never compiled into the library.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use crate::clock::{Clock, WallClock};

pub(crate) fn test_clock() -> TestClock {
    TestClock(Arc::new(Mutex::new(Inner {
        now: Instant::now(),
        next_id: 0,
        sleepers: Vec::new(),
        watchers: Vec::new(),
    })))
}

/// A hand-driven monotonic clock, the relay's copy of the client's double
/// (`zink-client/src/ports/clock/test_clock.rs`): `now` moves only on
/// `advance`, and `sleep` resolves the moment an `advance` crosses its
/// deadline, never by real elapsed time. Clones share one timeline.
#[derive(Clone)]
pub(crate) struct TestClock(Arc<Mutex<Inner>>);

struct Inner {
    now: Instant,
    next_id: u64,
    /// The parked sleeps. Whether one has fired is derived
    /// (`now >= deadline`), never stored.
    sleepers: Vec<(u64, Instant, Waker)>,
    /// Wakers parked in `wait_for_sleepers`, woken when a sleeper parks.
    watchers: Vec<Waker>,
}

impl TestClock {
    /// Move time forward, waking every sleeper it reaches.
    pub(crate) fn advance(&self, by: Duration) {
        let mut inner = self.0.lock().unwrap();
        inner.now = inner
            .now
            .checked_add(by)
            .expect("advance overflowed Instant");
        let now = inner.now;
        inner.sleepers.retain(|(_, deadline, waker)| {
            let due = *deadline <= now;
            if due {
                waker.wake_by_ref();
            }
            !due
        });
    }

    /// Resolve once `n` sleepers are parked: the hook to wait until a
    /// spawned task has its timer pending before advancing past it.
    pub(crate) fn wait_for_sleepers(&self, n: usize) -> impl Future<Output = ()> + Send {
        WaitForSleepers {
            inner: self.0.clone(),
            n,
        }
    }
}

impl Clock for TestClock {
    fn now(&self) -> Instant {
        self.0.lock().unwrap().now
    }

    fn sleep(&self, dur: Duration) -> impl Future<Output = ()> + Send {
        Sleep {
            inner: self.0.clone(),
            dur,
            registration: None,
        }
    }
}

/// Takes its deadline and parks on first poll (so a parked sleeper is
/// visible to `wait_for_sleepers`) and deregisters on drop (so a race's
/// losing timer stops counting).
struct Sleep {
    inner: Arc<Mutex<Inner>>,
    dur: Duration,
    /// `(id, deadline)`, fixed at first poll.
    registration: Option<(u64, Instant)>,
}

impl Future for Sleep {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let this = self.get_mut();
        let mut inner = this.inner.lock().unwrap();
        let (id, deadline) = *this.registration.get_or_insert_with(|| {
            let deadline = inner
                .now
                .checked_add(this.dur)
                .expect("sleep deadline overflowed Instant");
            inner.next_id += 1;
            (inner.next_id, deadline)
        });
        if inner.now >= deadline {
            inner.sleepers.retain(|(i, ..)| *i != id);
            return Poll::Ready(());
        }
        match inner.sleepers.iter_mut().find(|(i, ..)| *i == id) {
            Some(parked) => parked.2 = cx.waker().clone(),
            None => {
                inner.sleepers.push((id, deadline, cx.waker().clone()));
                for watcher in inner.watchers.drain(..) {
                    watcher.wake();
                }
            }
        }
        Poll::Pending
    }
}

impl Drop for Sleep {
    fn drop(&mut self) {
        if let Some((id, _)) = self.registration {
            let mut inner = self.inner.lock().unwrap();
            inner.sleepers.retain(|(i, ..)| *i != id);
        }
    }
}

struct WaitForSleepers {
    inner: Arc<Mutex<Inner>>,
    n: usize,
}

impl Future for WaitForSleepers {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let mut inner = self.inner.lock().unwrap();
        if inner.sleepers.len() >= self.n {
            Poll::Ready(())
        } else {
            inner.watchers.push(cx.waker().clone());
            Poll::Pending
        }
    }
}

/// A controllable wall clock (unix ms): tests advance the handle explicitly.
pub(crate) fn test_wall_clock() -> (Arc<Mutex<u64>>, TestWallClock) {
    let now = Arc::new(Mutex::new(1_700_000_000_000));
    (now.clone(), TestWallClock(now))
}

#[derive(Clone)]
pub(crate) struct TestWallClock(Arc<Mutex<u64>>);

impl WallClock for TestWallClock {
    fn now_ms(&self) -> u64 {
        *self.0.lock().unwrap()
    }
}
