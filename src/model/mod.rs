//! Canonical data model. Every other module imports its types from here.

mod action;
mod dependency;
mod distro;
mod migrate;
mod overlap;
mod package;
mod scan;
mod source;
mod summary;
mod update;

/// Default directory measured by the scanner and used for cache advice.
pub const PACMAN_CACHE_DIR: &str = "/var/cache/pacman/pkg/";

pub use action::{ActionKind, ActionPlan, ActionStep};
pub use dependency::{Confidence, DependencyEdge, EdgeKind};
pub use distro::Distro;
pub use migrate::{Direction, MigrationReport, PathKind, PathMapping};
pub use overlap::{MatchMethod, OverlapCandidate, PackageRef, PrimaryHeuristic, Tradeoff};
pub use package::{InstallReason, Package, RuntimeRef};
pub use scan::{CacheSizes, SCHEMA_VERSION, ScanResult, UpgradeEstimate};
pub use source::{FlatpakScope, Source, SourceCapabilities, SourceId, SourceKind};
pub use summary::{SourceSummary, summarize};
pub use update::{PendingUpdate, UpdateSize};
