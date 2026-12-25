//! Compares two directories, keeps an editable copy plan and carries it out.
//!
//! The crate knows nothing about the user interface.

pub mod cache;
pub mod compare;
pub mod fsutil;
pub mod glob;
pub mod hash;
pub mod jobs;
pub mod model;
pub mod plan;
pub mod progress;
pub mod scan;
pub mod store;
pub mod sync;
pub mod view;
