//! ROMFetcher core: search several ROM sites, merge duplicate files, rank
//! versions by the user's region preference and download with checks.
//!
//! This crate has no UI. The `romfetcher-cli` tool and its MCP server use it.

pub mod api;
pub mod download;
pub mod engine;
pub mod group;
pub mod http;
pub mod managed;
pub mod model;
pub mod naming;
pub mod platform;
pub mod queue;
pub mod search;
pub mod settings;
pub mod sources;
pub mod torrent;
pub mod update;

pub use engine::{Engine, SearchOutcome};
pub use group::{GameGroup, Version};
pub use model::{Fetch, RomEntry, SourceId};
pub use naming::Region;
pub use platform::Platform;
pub use settings::{AppPaths, Settings};
