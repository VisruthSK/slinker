use super::NodeId;
use crate::package::EnvironmentLabel;
use crate::package::{PackageId, PackageName};
use crate::syntax::NamespaceUse;
use crate::syntax::{CallSite, Span};
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct ReflectionFacts {
    pub(super) computed_namespace_info_reads: Vec<ComputedNamespaceInfoRead>,
    pub(super) loaded_queries: Vec<LoadedQuery>,
    pub(super) linked_reads: Vec<LinkedRead>,
    pub(super) unestablished_lookups: Vec<ProcessObservation>,
    pub(super) writes_past_namespaces: Vec<WritePastNamespaces>,
    pub(super) namespace_uses: Vec<NamespaceUseObservation>,
    registry_observations: Vec<ProcessObservation>,
    checked_registry_uses: HashSet<Span>,
    namespace_mutations: Vec<NamespaceMutation>,
    proved_mutations: HashSet<Span>,
    pub(super) written_callables: Vec<(PackageId, crate::package::BindingName, Span)>,
    pub(super) functions_passed_by_value: HashSet<(PackageId, crate::package::BindingName)>,
}

pub(super) struct NamespaceMutation {
    pub(super) source: crate::syntax::SourceId,
    pub(super) node: NodeId,
    pub(super) package: PackageId,
    pub(super) binding: String,
    pub(super) call: CallSite,
}

pub(super) struct NamespaceUseObservation {
    pub(super) source: crate::syntax::SourceId,
    pub(super) node: NodeId,
    pub(super) owner: PackageId,
    pub(super) binding: String,
    pub(super) environment: EnvironmentLabel,
    pub(super) usage: NamespaceUse,
    pub(super) declared_names: Option<Vec<PackageName>>,
    pub(super) only_describes_errors: bool,
}

pub(super) struct LoadedQuery {
    pub(super) source: crate::syntax::SourceId,
    pub(super) node: NodeId,
    pub(super) owner: PackageId,
    pub(super) name: PackageName,
    pub(super) call: CallSite,
}

#[derive(Clone, Copy)]
pub(super) enum ImportRecordsOf<'a> {
    Package(&'a str),
    Computed,
}

pub(super) struct LinkedRead {
    pub(super) name: PackageName,
    pub(super) observation: ProcessObservation,
}

pub(super) struct WritePastNamespaces {
    pub(super) name: crate::package::BindingName,
    pub(super) observation: ProcessObservation,
}

pub(super) struct ProcessObservation {
    pub(super) node: NodeId,
    pub(super) package: PackageId,
    pub(super) binding: String,
    pub(super) operation: String,
    pub(super) span: Span,
}

pub(super) struct ComputedNamespaceInfoRead {
    pub(super) node: NodeId,
    pub(super) package: PackageId,
    pub(super) binding: String,
    pub(super) field: String,
    pub(super) span: Span,
}

impl ReflectionFacts {
    pub(super) fn observe_namespace_mutation(&mut self, mutation: NamespaceMutation) {
        self.namespace_mutations.push(mutation);
    }
    pub(super) fn pass_function_by_value(
        &mut self,
        package: PackageId,
        binding: crate::package::BindingName,
    ) {
        self.functions_passed_by_value.insert((package, binding));
    }
    pub(super) fn prove_mutation(&mut self, span: Span) {
        self.proved_mutations.insert(span);
    }
    pub(super) fn take_unproved_mutations(&mut self) -> Vec<NamespaceMutation> {
        std::mem::take(&mut self.namespace_mutations)
            .into_iter()
            .filter(|mutation| {
                !self
                    .proved_mutations
                    .contains(&mutation.call.span.in_source(mutation.source))
            })
            .collect()
    }
    pub(super) fn observe_registry(&mut self, observation: ProcessObservation) {
        self.registry_observations.push(observation);
    }
    pub(super) fn check_registry_use(&mut self, span: Span) {
        self.checked_registry_uses.insert(span);
    }
    pub(super) fn take_raw_registry_observations(&mut self) -> Vec<ProcessObservation> {
        std::mem::take(&mut self.registry_observations)
            .into_iter()
            .filter(|observation| !self.checked_registry_uses.contains(&observation.span))
            .collect()
    }
}
