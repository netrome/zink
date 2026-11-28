//! The time ports, as in the relay (`zink-relay/src/clock.rs`, ADR 0004):
//! no production code here runs a raw timer or reads ambient time. Waits go
//! through `Clock::sleep`, deadlines through the derived `timeout`, so tests
//! drive both by hand.

use std::future::Future;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Monotonic time: token-cache expiry, rate-limit windows, deadlines.
pub trait Clock: Send + Sync + 'static {
    fn now(&self) -> Instant;
    fn sleep(&self, dur: Duration) -> impl Future<Output = ()> + Send;

    /// Race `fut` against `sleep(dur)`; `Err(TimedOut)` if the clock crosses
    /// the deadline first.
    fn timeout<F>(
        &self,
        dur: Duration,
        fut: F,
    ) -> impl Future<Output = Result<F::Output, TimedOut>> + Send
    where
        F: Future + Send,
    {
        let sleep = self.sleep(dur);
        async move {
            let mut fut = std::pin::pin!(fut);
            let mut sleep = std::pin::pin!(sleep);
            std::future::poll_fn(move |cx| {
                if let std::task::Poll::Ready(out) = fut.as_mut().poll(cx) {
                    return std::task::Poll::Ready(Ok(out));
                }
                sleep.as_mut().poll(cx).map(|()| Err(TimedOut))
            })
            .await
        }
    }
}

/// The deadline of [`Clock::timeout`] fired before its future resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimedOut;

/// Wall time in unix seconds: what a signed token request must state.
pub trait WallClock: Send + Sync + 'static {
    fn now_secs(&self) -> u64;
}

/// The real clock; implements both ports.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn sleep(&self, dur: Duration) -> impl Future<Output = ()> + Send {
        tokio::time::sleep(dur)
    }
}

impl WallClock for SystemClock {
    fn now_secs(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock before 1970")
            .as_secs()
    }
}
