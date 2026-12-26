mod description;
mod package;
mod staging;

pub use description::generated_description;
pub use package::{SourcePackageError, SourcePackageSnapshot};
pub(crate) use staging::install_source;
pub use staging::{StagedRoot, StagingError, stage_root};
