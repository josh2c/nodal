//! Core library for Nodal.

pub mod adapters;
pub mod ask;
pub mod context;
pub mod doctor;
pub mod engine;
pub mod env;
pub mod error;
pub mod fingerprint;
pub mod git;
pub mod lifecycle;
pub mod logging;
pub mod model;
pub mod output;
pub mod paths;
pub mod recipe;
pub mod runtime;
pub mod services;
pub mod setup;
pub mod store;
pub mod substrate;
pub mod workspace;

pub use crate::error::{Error, Result};

/// Version of this library, as published in `Cargo.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
