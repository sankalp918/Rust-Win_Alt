//! Background threads: one loads pages for the current query, one formats
//! messages for the rows on screen, one lists channels, one runs the
//! benchmark. Each reports through a channel and wakes the window.

use ev_core::filter::Filter;
use ev_core::model::ChannelInfo;
use ev_probe::{EventSource, FilteredCursor, Page, SourceError};
use std::collections::{HashSet, VecDeque};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Rows fetched per request.
pub const PAGE: usize = 256;

/// What the loader sends back.
pub enum LoadMsg {
    /// A page for the query started with this generation.
    Page { generation: u64, page: Page },
    /// The query could not be started or continued.
    Error { generation: u64, error: SourceError },
}

/// Pages the current query on demand. A new `start` abandons the old
/// thread, whose later messages carry a stale generation.
pub struct Loader {
    source: Arc<dyn EventSource>,
    tx: Sender<LoadMsg>,
    wake: Arc<dyn Fn() + Send + Sync>,
    generation: u64,
    request: Option<Sender<()>>,
}

impl Loader {
    /// `wake` runs after each message, typically to request a repaint.
    pub fn new(
        source: Arc<dyn EventSource>,
        tx: Sender<LoadMsg>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self {
            source,
            tx,
            wake: Arc::new(wake),
            generation: 0,
            request: None,
        }
    }

    /// Start a query and fetch its first page. Returns the generation.
    pub fn start(&mut self, channel: &str, filter: &Filter, search_messages: bool) -> u64 {
        self.generation += 1;
        let generation = self.generation;
        let (req_tx, req_rx) = mpsc::channel::<()>();
        self.request = Some(req_tx.clone());
        let _ = req_tx.send(()); // first page
        let source = self.source.clone();
        let tx = self.tx.clone();
        let wake = self.wake.clone();
        let channel = channel.to_string();
        let filter = filter.clone();
        let spawned = std::thread::Builder::new()
            .name("ev-loader".into())
            .spawn(move || {
                let mut cursor = match source.query(&channel, &filter) {
                    Ok(inner) if filter.needs_client_side() || search_messages => Cursor::Filtered(
                        FilteredCursor::new(inner, source, &channel, filter, search_messages),
                    ),
                    Ok(inner) => Cursor::Plain(inner),
                    Err(error) => {
                        let _ = tx.send(LoadMsg::Error { generation, error });
                        wake();
                        return;
                    }
                };
                // Each request means "one more page". Filtered cursors may
                // return empty, non-exhausted pages; keep going for those
                // until something arrives or the scan budget was spent a
                // few times, so the window can show progress in between.
                while req_rx.recv().is_ok() {
                    let mut attempts = 0;
                    loop {
                        attempts += 1;
                        match cursor.next_page(PAGE) {
                            Ok(page) => {
                                let done = page.exhausted;
                                let empty = page.records.is_empty();
                                if tx.send(LoadMsg::Page { generation, page }).is_err() {
                                    return;
                                }
                                wake();
                                if done {
                                    return;
                                }
                                if !empty || attempts >= 4 {
                                    break;
                                }
                            }
                            Err(error) => {
                                let _ = tx.send(LoadMsg::Error { generation, error });
                                wake();
                                return;
                            }
                        }
                    }
                }
            });
        if let Err(e) = spawned {
            let _ = self.tx.send(LoadMsg::Error {
                generation,
                error: SourceError::Os(format!("could not start the loader thread: {e}")),
            });
        }
        generation
    }

    /// Ask for one more page of the current query.
    pub fn request_more(&self) {
        if let Some(r) = &self.request {
            let _ = r.send(());
        }
    }
}

enum Cursor {
    Plain(Box<dyn ev_probe::EventCursor>),
    Filtered(FilteredCursor),
}

impl Cursor {
    fn next_page(&mut self, max: usize) -> Result<Page, SourceError> {
        match self {
            Cursor::Plain(c) => c.next_page(max),
            Cursor::Filtered(c) => c.next_page(max),
        }
    }
}

/// A formatted message, back from the message thread.
pub struct MessageMsg {
    /// Channel the record lives in.
    pub channel: String,
    /// Record id.
    pub record_id: u64,
    /// Text, or an explanation.
    pub text: String,
}

/// `(channel, record id)` waiting for a message.
type Job = (String, u64);
/// The queue shared with the message thread.
type JobQueue = Arc<(Mutex<VecDeque<Job>>, Condvar)>;

/// Formats messages for visible rows, newest request first, no duplicates.
pub struct Messages {
    queue: JobQueue,
    pending: HashSet<Job>,
    done: HashSet<Job>,
}

/// Most requests kept waiting; older ones are dropped when the user scrolls on.
const MAX_QUEUE: usize = 128;

impl Messages {
    /// Start the thread.
    pub fn new(
        source: Arc<dyn EventSource>,
        tx: Sender<MessageMsg>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let queue: JobQueue = Arc::new((Mutex::new(VecDeque::new()), Condvar::new()));
        let worker = queue.clone();
        let _ = std::thread::Builder::new()
            .name("ev-messages".into())
            .spawn(move || loop {
                let job = {
                    let (lock, cv) = &*worker;
                    let mut q = lock.lock().unwrap_or_else(|p| p.into_inner());
                    while q.is_empty() {
                        q = cv.wait(q).unwrap_or_else(|p| p.into_inner());
                    }
                    q.pop_front()
                };
                let Some((channel, record_id)) = job else {
                    continue;
                };
                let text = match source.message(&channel, record_id) {
                    Ok(t) => t,
                    Err(e) => format!("(message unavailable: {e})"),
                };
                if tx
                    .send(MessageMsg {
                        channel,
                        record_id,
                        text,
                    })
                    .is_err()
                {
                    return;
                }
                wake();
            });
        Self {
            queue,
            pending: HashSet::new(),
            done: HashSet::new(),
        }
    }

    /// Queue a record, most recent request first.
    pub fn want(&mut self, channel: &str, record_id: u64) {
        let key = (channel.to_string(), record_id);
        if self.done.contains(&key) || !self.pending.insert(key.clone()) {
            return;
        }
        let (lock, cv) = &*self.queue;
        let mut q = lock.lock().unwrap_or_else(|p| p.into_inner());
        q.push_front(key);
        while q.len() > MAX_QUEUE {
            if let Some(dropped) = q.pop_back() {
                self.pending.remove(&dropped);
            }
        }
        cv.notify_one();
    }

    /// Record that a message arrived.
    pub fn finished(&mut self, channel: &str, record_id: u64) {
        let key = (channel.to_string(), record_id);
        self.pending.remove(&key);
        self.done.insert(key);
    }

    /// Forget everything (new channel or query).
    pub fn reset(&mut self) {
        self.pending.clear();
        self.done.clear();
        let (lock, _) = &*self.queue;
        lock.lock().unwrap_or_else(|p| p.into_inner()).clear();
    }
}

/// List channels off the UI thread (enumerating them and counting the
/// classic logs can take a moment on a machine with hundreds of channels).
pub fn list_channels(
    source: Arc<dyn EventSource>,
    wake: impl Fn() + Send + Sync + 'static,
) -> Receiver<Result<Vec<ChannelInfo>, SourceError>> {
    let (tx, rx) = mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("ev-channels".into())
        .spawn(move || {
            let _ = tx.send(source.channels());
            wake();
        });
    rx
}

/// Benchmark figures.
#[derive(Clone, Debug, Default)]
pub struct Bench {
    /// Channel measured.
    pub channel: String,
    /// Time to open the query and get the first 256 events.
    pub first_page: Duration,
    /// Events loaded in the timed bulk phase.
    pub bulk_events: usize,
    /// Time for the bulk phase.
    pub bulk: Duration,
    /// Messages formatted in the message phase.
    pub messages: usize,
    /// Time for the message phase.
    pub message_time: Duration,
    /// Error, if the benchmark could not run.
    pub error: Option<String>,
}

impl Bench {
    /// Plain-text report.
    pub fn report(&self) -> String {
        if let Some(e) = &self.error {
            return format!("Benchmark of {}: {e}", self.channel);
        }
        let per_event = if self.bulk_events > 0 {
            self.bulk.as_secs_f64() * 1000.0 / self.bulk_events as f64
        } else {
            0.0
        };
        let per_msg = if self.messages > 0 {
            self.message_time.as_secs_f64() * 1000.0 / self.messages as f64
        } else {
            0.0
        };
        format!(
            "Benchmark of {}\n\
             First page (256 events) on screen: {:.0} ms\n\
             Loaded {} events in {:.0} ms ({:.3} ms per event)\n\
             Formatted {} messages in {:.0} ms ({:.2} ms per message)\n\
             \n\
             Compare with Event Viewer on the same log: open it, start a\n\
             stopwatch when you click the log, stop when the list is filled\n\
             and the status line shows the event count.",
            self.channel,
            self.first_page.as_secs_f64() * 1000.0,
            self.bulk_events,
            self.bulk.as_secs_f64() * 1000.0,
            per_event,
            self.messages,
            self.message_time.as_secs_f64() * 1000.0,
            per_msg,
        )
    }
}

/// Run the benchmark on a thread; the result arrives on the receiver.
pub fn run_bench(
    source: Arc<dyn EventSource>,
    channel: String,
    wake: impl Fn() + Send + Sync + 'static,
) -> Receiver<Bench> {
    let (tx, rx) = mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("ev-bench".into())
        .spawn(move || {
            let mut b = Bench {
                channel: channel.clone(),
                ..Default::default()
            };
            let started = Instant::now();
            let mut cursor = match source.query(&channel, &Filter::default()) {
                Ok(c) => c,
                Err(e) => {
                    b.error = Some(e.to_string());
                    let _ = tx.send(b);
                    wake();
                    return;
                }
            };
            let mut ids = Vec::new();
            match cursor.next_page(PAGE) {
                Ok(p) => ids.extend(p.records.iter().map(|r| r.record_id)),
                Err(e) => {
                    b.error = Some(e.to_string());
                    let _ = tx.send(b);
                    wake();
                    return;
                }
            }
            b.first_page = started.elapsed();
            let bulk_started = Instant::now();
            let mut loaded = 0;
            while loaded < 10_000 {
                match cursor.next_page(PAGE) {
                    Ok(p) => {
                        loaded += p.records.len();
                        if p.exhausted {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            b.bulk_events = loaded;
            b.bulk = bulk_started.elapsed();
            let msg_started = Instant::now();
            for id in ids.iter().take(100) {
                if source.message(&channel, *id).is_ok() {
                    b.messages += 1;
                }
            }
            b.message_time = msg_started.elapsed();
            let _ = tx.send(b);
            wake();
        });
    rx
}
