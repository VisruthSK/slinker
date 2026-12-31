use super::NodeId;
use crate::Version;
use crate::ir::{BindingLookup, NamespaceOperation, PackageQuestion};
use crate::package::{
    BindingName, ComponentName, DataSetId, DatasetName, NativeInterface, PackageId, PackageName,
    ResourcePath, SymbolName,
};
use crate::syntax::{ResourceRef, Span};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum NamespaceCall {
    Require,
    Operation(NamespaceOperation),
}

impl NamespaceCall {
    pub(super) fn arguments(self) -> (&'static [&'static str], &'static [&'static str]) {
        match self {
            Self::Require => (&["package", "...", "quietly"], &["quietly"]),
            Self::Operation(NamespaceOperation::As) => (&["ns", "base.OK"], &["base.OK"]),
            Self::Operation(NamespaceOperation::Get) => (&["name"], &[]),
            Self::Operation(NamespaceOperation::Load) => (
                &[
                    "package",
                    "lib.loc",
                    "keep.source",
                    "partial",
                    "versionCheck",
                    "keep.parse.data",
                ],
                &[],
            ),
        }
    }
}

#[derive(Clone, Debug)]
pub(super) enum PendingRelocation {
    NamespaceAccess {
        source: Span,
        package: PackageId,
        binding: BindingName,
        lookup: BindingLookup,
    },
    ResourceAccess {
        source: Span,
        package: PackageId,
        resource: ResourcePath,
    },
    AbsentResource {
        source: Span,
    },
    DroppedOption {
        source: Span,
    },
    RenamedOption {
        source: Span,
    },
    OptionLookup {
        source: Span,
        names: BTreeSet<BindingName>,
    },
    RequireNamespace {
        source: Span,
        loaded: Option<PackageId>,
    },
    NamespaceLoad {
        source: Span,
        package: PackageId,
        operation: NamespaceOperation,
    },
    PackageVersion {
        source: Span,
        version: Version,
    },
    LoadedQuery {
        source: Span,
        package: PackageId,
    },
    NamespaceArgument {
        source: Span,
        package: PackageId,
    },
    DescriptionArgument {
        source: Span,
        package: PackageId,
    },
    DatasetAccess {
        source: Span,
        package: PackageId,
        dataset: DatasetName,
    },
    DataArgument {
        source: Span,
        package: PackageId,
        sets: Vec<DataSetId>,
    },
    NativeSymbol {
        source: Span,
        package: PackageId,
        component: ComponentName,
        symbol: SymbolName,
        interface: NativeInterface,
    },
    NativeLibrary {
        source: Span,
        package: PackageId,
        component: ComponentName,
    },
    InstalledQuery {
        source: Span,
        package: PackageId,
        check: bool,
    },
    AskedWhileRunning {
        source: Span,
        question: PackageQuestion,
        linked: BTreeSet<PackageId>,
    },
}

impl PendingRelocation {
    pub(super) fn namespace(source: Span, package: PackageId, call: NamespaceCall) -> Self {
        match call {
            NamespaceCall::Require => Self::RequireNamespace {
                source,
                loaded: Some(package),
            },
            NamespaceCall::Operation(operation) => Self::NamespaceLoad {
                source,
                package,
                operation,
            },
        }
    }

    pub(super) fn source(&self) -> &Span {
        match self {
            Self::NamespaceAccess { source, .. }
            | Self::ResourceAccess { source, .. }
            | Self::AbsentResource { source }
            | Self::DroppedOption { source }
            | Self::RenamedOption { source }
            | Self::OptionLookup { source, .. }
            | Self::RequireNamespace { source, .. }
            | Self::NamespaceLoad { source, .. }
            | Self::PackageVersion { source, .. }
            | Self::LoadedQuery { source, .. }
            | Self::NamespaceArgument { source, .. }
            | Self::DatasetAccess { source, .. }
            | Self::DataArgument { source, .. }
            | Self::DescriptionArgument { source, .. }
            | Self::NativeSymbol { source, .. }
            | Self::NativeLibrary { source, .. }
            | Self::InstalledQuery { source, .. }
            | Self::AskedWhileRunning { source, .. } => source,
        }
    }

    pub(super) fn replaces_observation(&self) -> bool {
        matches!(
            self,
            Self::ResourceAccess { .. }
                | Self::AbsentResource { .. }
                | Self::DroppedOption { .. }
                | Self::RenamedOption { .. }
                | Self::OptionLookup { .. }
                | Self::RequireNamespace { loaded: None, .. }
                | Self::PackageVersion { .. }
                | Self::DescriptionArgument { .. }
        )
    }

    pub(super) fn named_namespace(&self) -> Option<PackageId> {
        match self {
            Self::NamespaceAccess { package, .. }
            | Self::NamespaceLoad { package, .. }
            | Self::LoadedQuery { package, .. }
            | Self::NamespaceArgument { package, .. }
            | Self::DatasetAccess { package, .. }
            | Self::DataArgument { package, .. }
            | Self::NativeSymbol { package, .. }
            | Self::NativeLibrary { package, .. }
            | Self::InstalledQuery { package, .. } => Some(*package),
            Self::RequireNamespace { loaded, .. } => *loaded,
            Self::ResourceAccess { .. }
            | Self::AbsentResource { .. }
            | Self::DroppedOption { .. }
            | Self::RenamedOption { .. }
            | Self::OptionLookup { .. }
            | Self::PackageVersion { .. }
            | Self::DescriptionArgument { .. }
            | Self::AskedWhileRunning { .. } => None,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct SyntaxObservation {
    pub(super) node: NodeId,
    pub(super) package: PackageId,
    pub(super) span: Span,
    pub(super) callee: BindingName,
}

#[derive(Default)]
pub(super) struct RelocationPlan {
    relocations: Vec<PendingRelocation>,
    pub(super) defaulted_resources: Vec<DefaultedResource>,
    pub(super) dynamic_resource_lookups: Vec<(NodeId, PackageId, Span)>,
    observations: Vec<SyntaxObservation>,
}

pub(super) struct DefaultedResource {
    pub(super) source: crate::syntax::SourceId,
    pub(super) node: NodeId,
    pub(super) owner: PackageId,
    pub(super) package: PackageName,
    pub(super) reference: ResourceRef,
}

impl RelocationPlan {
    pub(super) fn push(&mut self, relocation: PendingRelocation) {
        self.relocations.push(relocation);
    }

    pub(super) fn relocations(&self) -> &[PendingRelocation] {
        &self.relocations
    }

    pub(super) fn observe(&mut self, observation: SyntaxObservation) {
        self.observations.push(observation);
    }

    pub(super) fn observations_of_rewritten_syntax(&self) -> Vec<SyntaxObservation> {
        self.observations
            .iter()
            .filter(|observation| {
                self.relocations
                    .iter()
                    .any(|relocation| observation.span.overlaps(relocation.source()))
            })
            .cloned()
            .collect()
    }
}
