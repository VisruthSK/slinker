mod description;
mod own_code;
mod package;
mod staging;

pub use description::generated_description;
pub use package::{SourcePackageError, SourcePackageSnapshot};
pub(crate) use staging::install_source;
pub use staging::{StagedRoot, StagingError, freeze_and_stage, stage_root};
