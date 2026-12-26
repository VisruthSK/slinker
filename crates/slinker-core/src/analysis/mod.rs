mod activation;
mod arguments;
mod call;
mod caller_frames;
mod calls;
pub(crate) mod data_scripts;
mod dataset;
mod dependencies;
pub mod diagnostic;
mod discovery;
mod dynamic_names;
mod environments;
pub mod explain;
pub mod export;
mod finalize;
pub mod graph;
mod guarded;
mod guards;
mod invocation;
mod load_classes;
mod namespace;
mod namespace_use;
mod native;
pub mod need;
mod options;
mod parse_cache;
mod process;
mod reflection;
mod relocation;
mod resolution;
mod s3;
pub(crate) mod s4;
mod scheduler;
mod state;

use crate::Result;
use crate::package::{PackageName, PackageProvider};
use environments::ReachableFrames;
use state::{AnalysisOptions, AnalyzerState};
use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

pub use diagnostic::{Diagnostic, Evidence, RejectCode};
pub use explain::{
    ComponentPosition, EXPLANATION_SCHEMA_VERSION, EdgePosition, ExplanationComponent,
    ExplanationDag, ExplanationEdge, ExplanationError, ExplanationEvidence, ExplanationMember,
    ExplanationPackage, ExplanationRoot, ExplanationStats, MemberPosition, PackagePosition,
    PresentationClass, PresentationVisibility, ProjectedExplanationEdge, RootPosition,
};
pub use export::{
    GraphBlockerExport, GraphEdgeReasonExport, GraphNodeKindExport, GraphSourceExport,
    PackageIdentityExport, TargetIdentityExport,
};
pub use finalize::LinkIr;
pub use graph::{Edge, EdgeKind, Graph, Node, NodeId, NodeKind, UnidentifiedCall};
pub use need::{GenericId, LifecycleHook, Need, S3Id, Schedule};
pub use options::PrivateOption;

pub const ANALYSIS_STACK_BYTES: usize = 64 * 1024 * 1024;

pub struct Linker<P: PackageProvider> {
    packages: P,
    options: AnalysisOptions,
}

impl<P: PackageProvider> Linker<P> {
    pub fn new(packages: P, threads: usize) -> Self {
        Self {
            packages,
            options: AnalysisOptions {
                threads,
                schedule: Schedule::default(),
                provenance: true,
                linked_packages: HashSet::new(),
                explicit_external_packages: HashSet::new(),
                private_options: BTreeSet::new(),
                root_description: None,
            },
        }
    }

    #[doc(hidden)]
    #[must_use]
    pub fn with_schedule(mut self, schedule: Schedule) -> Self {
        self.options.schedule = schedule;
        self
    }

    #[must_use]
    pub fn without_provenance(mut self) -> Self {
        self.options.provenance = false;
        self
    }

    #[must_use]
    pub fn with_linked_packages(
        mut self,
        packages: impl IntoIterator<Item = impl Into<PackageName>>,
    ) -> Self {
        self.options
            .linked_packages
            .extend(packages.into_iter().map(Into::into));
        self
    }

    #[must_use]
    pub fn with_external_packages(
        mut self,
        packages: impl IntoIterator<Item = impl Into<PackageName>>,
    ) -> Self {
        self.options
            .explicit_external_packages
            .extend(packages.into_iter().map(Into::into));
        self
    }

    #[must_use]
    pub fn with_private_options(
        mut self,
        options: impl IntoIterator<Item = PrivateOption>,
    ) -> Self {
        self.options.private_options.extend(options);
        self
    }

    #[must_use]
    pub fn with_root_source(mut self, description: impl Into<Arc<str>>) -> Self {
        self.options.root_description = Some(description.into());
        self
    }

    pub fn analyze(self, root: &str) -> Result<LinkIr> {
        let _span = crate::profile::span(crate::profile::Probe::Analysis);
        let mut packages = self.packages;
        let mut reachable = ReachableFrames::default();
        let state = loop {
            let state =
                AnalyzerState::new(packages, root, self.options.clone(), reachable.clone())?
                    .run()?;
            if !reachable.absorb(state.frames_reached_by_unknown_code()?) {
                break state;
            }
            packages = state.packages.into_store();
        };
        let _finalize = crate::profile::span(crate::profile::Probe::Finalize);
        state.finalize()
    }
}
