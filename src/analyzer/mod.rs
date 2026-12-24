//! Analysis layer: dep graph, why queries, overlap detection, orphan detection.
//!
//! Pure: given the same `ScanResult`, always produces the same output. Never
//! calls providers or subprocesses, never writes to disk.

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
// Named in bin code only through WhyDetail.tree's type; tests construct it.
#[allow(unused_imports)]
pub use why::TreeNode;
