//! Platform-neutral core of the file explorer. No OS access lives here.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod entry;
pub mod listing;
pub mod naming;
pub mod nav;
pub mod time;

pub use tm_core::model::format_bytes;
pub mod treemap;
