//! Site adapters. Each one turns a query into `RomEntry` values.

pub mod archive_login;
pub mod internet_archive;
pub mod planetemu;
pub mod prowlarr;
pub mod vimm;

use crate::model::{RomEntry, SourceId};

pub trait Source: Send + Sync {
    fn id(&self) -> SourceId;

    /// Search the site. `query` is the user's text, unchanged.
    fn search(&self, query: &str) -> anyhow::Result<Vec<RomEntry>>;
}
