//! "Include subfolders" search: a worker thread streams matching entries
//! from the whole tree under the current folder, newest generation wins.

use fx_core::entry::Entry;
use fx_fs::search::{search, SearchHit, SEARCH_CAP};
use fx_fs::CancelToken;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;

/// Wait this long after the last keystroke before searching the tree.
pub const DEBOUNCE_MS: u64 = 350;
/// Longest query handed to the worker.
const MAX_NEEDLE: usize = 256;

/// The query as the worker will see it: trimmed and capped.
pub fn normalize(needle: &str) -> String {
    needle.trim().chars().take(MAX_NEEDLE).collect()
}

enum Msg {
    Hits(u64, Vec<SearchHit>),
    Done(u64),
}

/// A running or finished subfolder search.
pub struct DeepSearch {
    root: PathBuf,
    needle: String,
    rx: Receiver<Msg>,
    tx: Sender<Msg>,
    wake: Arc<dyn Fn() + Send + Sync>,
    generation: u64,
    cancel: CancelToken,
    /// Matching entries, shallowest first.
    pub results: Vec<Entry>,
    /// The walk has finished (or hit the cap).
    pub done: bool,
    /// The worker could not start.
    pub error: Option<String>,
}

impl DeepSearch {
    /// Begin searching `root` for `needle`. `wake` is called after every batch.
    pub fn start(root: PathBuf, needle: &str, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (tx, rx) = mpsc::channel();
        let mut s = Self {
            root,
            needle: String::new(),
            rx,
            tx,
            wake: Arc::new(wake),
            generation: 0,
            cancel: CancelToken::new(),
            results: Vec::new(),
            done: true,
            error: None,
        };
        s.restart(needle);
        s
    }

    /// Folder being searched.
    pub fn root(&self) -> &PathBuf {
        &self.root
    }

    /// Current query text.
    pub fn needle(&self) -> &str {
        &self.needle
    }

    /// Hit the result cap, so some matches were never seen.
    pub fn truncated(&self) -> bool {
        self.done && self.results.len() >= SEARCH_CAP
    }

    /// Drop results and search again with a new needle in the same root.
    pub fn restart(&mut self, needle: &str) {
        self.cancel.cancel();
        self.cancel = CancelToken::new();
        self.generation += 1;
        self.needle = normalize(needle);
        self.error = None;
        self.results.clear();
        self.done = self.needle.is_empty();
        if self.done {
            return;
        }
        let (generation, token, tx, wake) = (
            self.generation,
            self.cancel.clone(),
            self.tx.clone(),
            self.wake.clone(),
        );
        let (root, needle) = (self.root.clone(), self.needle.clone());
        let spawned = std::thread::Builder::new()
            .name("fx-search".into())
            .spawn(move || {
                search(&root, &needle, &token, |hits| {
                    let ok = tx.send(Msg::Hits(generation, hits)).is_ok();
                    wake();
                    ok && !token.is_cancelled()
                });
                if !token.is_cancelled() {
                    let _ = tx.send(Msg::Done(generation));
                    wake();
                }
            });
        if let Err(e) = spawned {
            self.done = true;
            self.error = Some(format!("Cannot start the search: {e}"));
        }
    }

    /// Stop the worker. The needle is forgotten so that pressing Enter (or
    /// any later sync with the same text) starts a fresh search.
    pub fn stop(&mut self) {
        self.cancel.cancel();
        self.done = true;
        self.needle.clear();
    }

    /// Pull in what the worker produced; returns true if anything changed.
    pub fn drain(&mut self) -> bool {
        let mut changed = false;
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Hits(g, hits) if g == self.generation => {
                    self.results.extend(hits.into_iter().map(|h| h.entry));
                    changed = true;
                }
                Msg::Done(g) if g == self.generation => {
                    self.done = true;
                    changed = true;
                }
                _ => {}
            }
        }
        changed
    }
}

impl Drop for DeepSearch {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
