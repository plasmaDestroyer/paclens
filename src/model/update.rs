use serde::{Deserialize, Serialize};

use super::SourceId;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingUpdate {
    pub package_name: String,
    pub current_version: String,
    /// Empty: there is an update, but the source does not say which version.
    pub available_version: String,
    pub source_id: SourceId,
    #[serde(default)]
    pub size: UpdateSize,
}

/// `None` is unknown, never zero.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateSize {
    /// For a cold cache: the tool may already hold some of it.
    pub download: Option<u64>,
    /// Installed size after the update, less the size before it.
    pub net: Option<i64>,
}
