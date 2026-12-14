//! Platform-neutral core of the task manager.
//!
//! Nothing in this crate touches the operating system. It defines the data
//! model, the sampling loop, bounded history and the table view model, all of
//! which are unit tested on any platform.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod model;
pub mod policy;
