//! Background directory listing with generation tags so a slow listing of
//! the previous folder can never overwrite the current one.

use crate::{list_dir, CancelToken};
use fx_core::entry::Entry;
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::sync::Arc;

/// Messages from the listing thread.
#[derive(Debug)]
pub enum ListMessage {
    /// Some entries of the listing started with `generation`.
    Batch {
        /// Which `start` call this belongs to.
        generation: u64,
        /// The entries.
        entries: Vec<Entry>,
    },
    /// The listing is complete.
    Done {
        /// Which `start` call this belongs to.
        generation: u64,
    },
    /// The directory could not be read.
    Error {
        /// Which `start` call this belongs to.
        generation: u64,
        /// Human readable reason.
        message: String,
    },
}

/// Starts listing threads; the newest `start` cancels the previous one.
pub struct Lister {
    tx: Sender<ListMessage>,
    wake: Arc<dyn Fn() + Send + Sync>,
    generation: u64,
    current: Option<CancelToken>,
}

impl Lister {
    /// `wake` is called after every message, typically to request a repaint.
    pub fn new(tx: Sender<ListMessage>, wake: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            tx,
            wake: Arc::new(wake),
            generation: 0,
            current: None,
        }
    }

    /// Begin listing `dir`; returns the generation its messages will carry.
    pub fn start(&mut self, dir: PathBuf) -> u64 {
        if let Some(old) = self.current.take() {
            old.cancel();
        }
        self.generation += 1;
        let generation = self.generation;
        let token = CancelToken::new();
        self.current = Some(token.clone());
        let tx = self.tx.clone();
        let wake = self.wake.clone();
        std::thread::Builder::new()
            .name("fx-lister".into())
            .spawn(move || {
                let result = list_dir(&dir, &token, |entries| {
                    let ok = tx
                        .send(ListMessage::Batch {
                            generation,
                            entries,
                        })
                        .is_ok();
                    wake();
                    ok && !token.is_cancelled()
                });
                if token.is_cancelled() {
                    return;
                }
                let msg = match result {
                    Ok(()) => ListMessage::Done { generation },
                    Err(e) => ListMessage::Error {
                        generation,
                        message: e.to_string(),
                    },
                };
                let _ = tx.send(msg);
                wake();
            })
            .expect("spawn lister thread");
        generation
    }

    /// Stop the current listing, if any.
    pub fn cancel(&mut self) {
        if let Some(old) = self.current.take() {
            old.cancel();
        }
    }
}

impl Drop for Lister {
    fn drop(&mut self) {
        self.cancel();
    }
}
