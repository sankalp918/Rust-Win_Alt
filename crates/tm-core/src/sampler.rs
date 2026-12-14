//! Background sampling thread publishing immutable snapshots.
//!
//! The sampler owns the [`ProcessSource`], calls it on a timer and publishes
//! each result as an `Arc<Snapshot>` through an atomic swap. Readers never
//! block the sampler and the sampler never blocks readers.

use crate::history::History;
use crate::model::Snapshot;
use crate::source::ProcessSource;
use arc_swap::ArcSwap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// Tunables for [`Sampler::spawn`].
#[derive(Clone, Debug)]
pub struct SamplerConfig {
    /// Time between samples. Clamped to [`Sampler::MIN_INTERVAL`]..=[`Sampler::MAX_INTERVAL`].
    pub interval: Duration,
    /// Number of samples of history to keep for charts.
    pub history_len: usize,
}

impl Default for SamplerConfig {
    fn default() -> Self {
        Self {
            interval: Duration::from_secs(1),
            history_len: 120,
        }
    }
}

type Callback = Arc<Mutex<Option<Box<dyn Fn() + Send + 'static>>>>;

/// Handle to the sampling thread. Dropping it stops the thread.
pub struct Sampler {
    slot: Arc<ArcSwap<Snapshot>>,
    history: Arc<Mutex<History>>,
    interval_ms: Arc<AtomicU64>,
    on_sample: Callback,
    /// Dropped to stop the thread; a message on it forces an immediate sample.
    wake: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Sampler {
    /// Fastest sampling allowed; faster than this costs more CPU than it shows.
    pub const MIN_INTERVAL: Duration = Duration::from_millis(100);
    /// Slowest sampling allowed.
    pub const MAX_INTERVAL: Duration = Duration::from_secs(60);

    /// Take one sample synchronously, then start sampling in the background.
    ///
    /// Taking the first sample before returning means [`Sampler::latest`]
    /// always has a real snapshot; the UI never has to handle "no data yet".
    pub fn spawn(mut source: Box<dyn ProcessSource>, config: SamplerConfig) -> Self {
        let interval = clamp_interval(config.interval);
        let mut history = History::new(config.history_len);
        let first = source.sample(1);
        history.push(first.system());

        let slot = Arc::new(ArcSwap::from_pointee(first));
        let history = Arc::new(Mutex::new(history));
        let interval_ms = Arc::new(AtomicU64::new(interval.as_millis() as u64));
        let on_sample: Callback = Arc::new(Mutex::new(None));
        let (wake_tx, wake_rx) = mpsc::channel::<()>();

        let thread = {
            let slot = slot.clone();
            let history = history.clone();
            let interval_ms = interval_ms.clone();
            let on_sample = on_sample.clone();
            std::thread::Builder::new()
                .name("tm-sampler".into())
                .spawn(move || {
                    let mut seq = 1u64;
                    loop {
                        let wait = Duration::from_millis(interval_ms.load(Ordering::Relaxed));
                        match wake_rx.recv_timeout(wait) {
                            Err(RecvTimeoutError::Disconnected) => return,
                            Ok(()) | Err(RecvTimeoutError::Timeout) => {}
                        }
                        seq += 1;
                        let snap = source.sample(seq);
                        if let Ok(mut h) = history.lock() {
                            h.push(snap.system());
                        }
                        slot.store(Arc::new(snap));
                        if let Ok(cb) = on_sample.lock() {
                            if let Some(cb) = cb.as_ref() {
                                cb();
                            }
                        }
                    }
                })
                .expect("spawn sampler thread")
        };

        Self {
            slot,
            history,
            interval_ms,
            on_sample,
            wake: Some(wake_tx),
            thread: Some(thread),
        }
    }

    /// Register a callback run on the sampler thread after every sample,
    /// typically to request a UI repaint. Keep it cheap and non-blocking.
    pub fn with_on_sample(self, f: impl Fn() + Send + 'static) -> Self {
        if let Ok(mut slot) = self.on_sample.lock() {
            *slot = Some(Box::new(f));
        }
        self
    }

    /// The most recent snapshot. Cheap; never blocks.
    pub fn latest(&self) -> Arc<Snapshot> {
        self.slot.load_full()
    }

    /// A copy of the chart history at this moment.
    pub fn history(&self) -> History {
        match self.history.lock() {
            Ok(h) => h.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Current sampling interval.
    pub fn interval(&self) -> Duration {
        Duration::from_millis(self.interval_ms.load(Ordering::Relaxed))
    }

    /// Change the sampling interval; takes effect after the current wait.
    pub fn set_interval(&self, interval: Duration) {
        let clamped = clamp_interval(interval);
        self.interval_ms
            .store(clamped.as_millis() as u64, Ordering::Relaxed);
        if let Some(wake) = &self.wake {
            let _ = wake.send(());
        }
    }
}

impl Drop for Sampler {
    fn drop(&mut self) {
        // Dropping the sender disconnects the channel, which wakes the thread.
        drop(self.wake.take());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn clamp_interval(d: Duration) -> Duration {
    d.clamp(Sampler::MIN_INTERVAL, Sampler::MAX_INTERVAL)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Snapshot, SystemInfo};
    use crate::source::ProcessSource;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    struct Counting(Arc<AtomicUsize>);
    impl ProcessSource for Counting {
        fn sample(&mut self, seq: u64) -> Snapshot {
            self.0.fetch_add(1, Ordering::SeqCst);
            Snapshot::new(
                seq,
                SystemInfo {
                    cpu_total_percent: seq as f32,
                    ..Default::default()
                },
                vec![],
            )
        }
    }

    fn wait_until(deadline: Duration, mut f: impl FnMut() -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < deadline {
            if f() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        f()
    }

    #[test]
    fn sampler_publishes_increasing_snapshots_and_history() {
        let calls = Arc::new(AtomicUsize::new(0));
        let sampler = Sampler::spawn(
            Box::new(Counting(calls.clone())),
            SamplerConfig {
                interval: Duration::from_millis(100),
                history_len: 8,
            },
        );
        assert!(wait_until(Duration::from_secs(5), || sampler
            .latest()
            .seq()
            >= 4));
        let a = sampler.latest().seq();
        assert!(wait_until(Duration::from_secs(5), || sampler
            .latest()
            .seq()
            > a));
        let hist = sampler.history();
        assert!(hist.len() >= 2 && hist.len() <= 8);
        assert!(
            hist.cpu()
                .collect::<Vec<_>>()
                .windows(2)
                .all(|w| w[1] > w[0]),
            "history is in sample order"
        );
    }

    #[test]
    fn first_snapshot_is_available_immediately_after_spawn() {
        let sampler = Sampler::spawn(
            Box::new(Counting(Arc::new(AtomicUsize::new(0)))),
            SamplerConfig {
                interval: Duration::from_secs(3600),
                history_len: 4,
            },
        );
        // spawn samples once synchronously so the UI never sees an empty slot.
        assert_eq!(sampler.latest().seq(), 1);
        assert_eq!(sampler.history().len(), 1);
    }

    #[test]
    fn stop_joins_the_thread_and_stops_sampling() {
        let calls = Arc::new(AtomicUsize::new(0));
        let sampler = Sampler::spawn(
            Box::new(Counting(calls.clone())),
            SamplerConfig {
                interval: Duration::from_millis(100),
                history_len: 4,
            },
        );
        assert!(wait_until(Duration::from_secs(5), || calls
            .load(Ordering::SeqCst)
            >= 3));
        drop(sampler); // must return promptly even though the interval loop is running
        let after = calls.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(250));
        assert_eq!(calls.load(Ordering::SeqCst), after, "no samples after drop");
    }

    #[test]
    fn interval_can_be_changed_at_runtime_and_is_clamped() {
        let sampler = Sampler::spawn(
            Box::new(Counting(Arc::new(AtomicUsize::new(0)))),
            SamplerConfig {
                interval: Duration::from_millis(5),
                history_len: 4,
            },
        );
        sampler.set_interval(Duration::from_millis(0));
        assert_eq!(sampler.interval(), Sampler::MIN_INTERVAL);
        sampler.set_interval(Duration::from_secs(10_000));
        assert_eq!(sampler.interval(), Sampler::MAX_INTERVAL);
        sampler.set_interval(Duration::from_millis(250));
        assert_eq!(sampler.interval(), Duration::from_millis(250));
    }

    #[test]
    fn shortening_the_interval_wakes_the_sampler_promptly() {
        let sampler = Sampler::spawn(
            Box::new(Counting(Arc::new(AtomicUsize::new(0)))),
            SamplerConfig {
                interval: Duration::from_secs(60),
                history_len: 4,
            },
        );
        assert_eq!(sampler.latest().seq(), 1);
        // Make sure the thread is really parked in its 60 s wait first.
        std::thread::sleep(Duration::from_millis(300));
        let t = Instant::now();
        sampler.set_interval(Duration::from_millis(100));
        assert!(wait_until(Duration::from_secs(5), || sampler
            .latest()
            .seq()
            >= 2));
        assert!(
            t.elapsed() < Duration::from_secs(2),
            "took {:?}, old 60 s wait was not interrupted",
            t.elapsed()
        );
    }

    #[test]
    fn on_sample_callback_fires_for_each_sample() {
        let fired = Arc::new(AtomicUsize::new(0));
        let f2 = fired.clone();
        let sampler = Sampler::spawn(
            Box::new(Counting(Arc::new(AtomicUsize::new(0)))),
            SamplerConfig {
                interval: Duration::from_millis(100),
                history_len: 4,
            },
        )
        .with_on_sample(move || {
            f2.fetch_add(1, Ordering::SeqCst);
        });
        assert!(wait_until(Duration::from_secs(5), || fired
            .load(Ordering::SeqCst)
            >= 3));
        drop(sampler);
    }

    #[test]
    fn many_concurrent_readers_never_block_or_panic() {
        let sampler = Arc::new(Sampler::spawn(
            Box::new(Counting(Arc::new(AtomicUsize::new(0)))),
            SamplerConfig {
                interval: Duration::from_millis(100),
                history_len: 64,
            },
        ));
        let readers: Vec<_> = (0..16)
            .map(|_| {
                let s = sampler.clone();
                std::thread::spawn(move || {
                    let mut last = 0;
                    for _ in 0..2000 {
                        let snap = s.latest();
                        assert!(snap.seq() >= last, "snapshots never go backwards");
                        last = snap.seq();
                        let _ = s.history().len();
                    }
                    last
                })
            })
            .collect();
        for r in readers {
            assert!(r.join().unwrap() >= 1);
        }
    }
}
