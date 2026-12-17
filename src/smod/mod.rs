//! Runtime `.smod` loading seam: manifest/archive validation and source-build harness planning.

pub mod loader;
pub mod package;

pub use loader::*;
pub use package::*;
