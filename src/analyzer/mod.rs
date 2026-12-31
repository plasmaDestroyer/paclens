//! Pure: no subprocesses, no disk writes.

pub mod cached;
pub mod dblock;
mod graph;
pub mod history;
pub mod kernel;
pub mod migrate;
pub mod mirror;
pub mod news;
pub mod outranked;
mod overlap;
pub mod pacfiles;
pub mod prompt;
pub mod provenance;
pub mod services;
pub mod sessions;
pub mod shadows;
pub mod version;
mod why;

pub use graph::DepGraph;
pub use kernel::{RebootStatus, reboot_status};
pub use overlap::detect_overlaps;
pub use pacfiles::PacFile;
pub use services::{StaleUnit, stale_units};
pub use why::{Verdict, WhyDetail, WhyReport, tree_lines, why, why_package};
// Named only in tests; the binary reaches it through `WhyDetail`.
#[allow(unused_imports)]
pub use why::TreeNode;
