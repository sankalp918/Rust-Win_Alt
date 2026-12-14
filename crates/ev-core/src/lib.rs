//! Platform-neutral core of the event viewer. No OS access lives here.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod filter;
pub mod model;
pub mod pager;
pub mod view;

pub use fx_core::time::{civil_from_unix, format_timestamp};
