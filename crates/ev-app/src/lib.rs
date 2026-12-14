//! Event viewer application: the window (`app`) and its worker threads
//! (`worker`). Split from the binary so the workers can be tested.
#![forbid(unsafe_code)]

pub mod app;
pub mod icons;
pub mod worker;
