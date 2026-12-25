//! Pending update representation (design §7).

use serde::{Deserialize, Serialize};

use super::SourceId;

/// One available update for an installed package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingUpdate {
    pub package_name: String,
    pub current_version: String,
    pub available_version: String,
    pub source_id: SourceId,
    #[serde(default)]
    pub size: UpdateSize,
}

/// What an update costs, where its tool says. Unknown is `None`, never zero.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateSize {
    /// Download for a cold cache: the tool may already hold some of it.
    pub download: Option<u64>,
    /// Installed size after the update, less the size before it.
    pub net: Option<i64>,
}
