use super::graph::NodeId;
use crate::package::{BindingName, PackageId};
use crate::syntax::Span;
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct DynamicNames {
    creators: Vec<NameCreator>,
    unresolved: Vec<UnresolvedName>,
    skipped: BTreeSet<SkippedValue>,
    stored: BTreeSet<BindingName>,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct SkippedValue {
    pub(super) package: PackageId,
    pub(super) name: BindingName,
    pub(super) is_imported: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct NameCreator {
    pub(super) node: NodeId,
    pub(super) package: PackageId,
    pub(super) binding: BindingName,
    pub(super) operation: CreatorOperation,
    pub(super) name: CreatedName,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) enum CreatorOperation {
    Assign,
    DelayedAssign,
    MakeActiveBinding,
    List2env,
    EnvironmentAssign,
    SuperAssign,
    DynLibRegistration,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum CreatedName {
    Named(BindingName),
    Any,
}

pub(super) struct UnresolvedName {
    pub(super) package: PackageId,
    pub(super) binding: Option<BindingName>,
    pub(super) name: BindingName,
    pub(super) span: Span,
}

impl std::fmt::Display for CreatorOperation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Assign => "assign",
            Self::DelayedAssign => "delayedAssign",
            Self::MakeActiveBinding => "makeActiveBinding",
            Self::List2env => "list2env",
            Self::EnvironmentAssign => "environment<-",
            Self::SuperAssign => "<<-",
            Self::DynLibRegistration => "useDynLib(.registration = TRUE)",
        })
    }
}

impl NameCreator {
    pub(super) fn created_name(&self) -> Option<&BindingName> {
        match &self.name {
            CreatedName::Named(created) => Some(created),
            CreatedName::Any => None,
        }
    }

    fn can_bind(&self, name: &BindingName) -> bool {
        match &self.name {
            CreatedName::Named(created) => created == name,
            CreatedName::Any => true,
        }
    }
}

impl DynamicNames {
    pub(super) fn observe_creator(&mut self, creator: NameCreator) {
        self.creators.push(creator);
    }

    pub(super) fn created_names(&self) -> impl Iterator<Item = &BindingName> {
        self.creators.iter().filter_map(NameCreator::created_name)
    }

    pub(super) fn can_create(&self, name: &BindingName) -> bool {
        self.creators.iter().any(|creator| creator.can_bind(name))
    }

    pub(super) fn observe_skipped_value(&mut self, value: SkippedValue) {
        self.skipped.insert(value);
    }

    pub(super) fn observe_store(&mut self, name: BindingName) {
        self.stored.insert(name);
    }

    pub(super) fn uncertain_values(&self) -> Vec<SkippedValue> {
        self.skipped
            .iter()
            .filter(|value| {
                value.is_imported
                    || self.stored.contains(&value.name)
                    || self.creators.iter().any(|creator| {
                        creator.operation != CreatorOperation::DynLibRegistration
                            && creator.can_bind(&value.name)
                    })
            })
            .cloned()
            .collect()
    }

    pub(super) fn observe_unresolved(&mut self, name: UnresolvedName) {
        self.unresolved.push(name);
    }

    pub(super) fn creatable<K: Ord>(
        &self,
        canonical_key: impl Fn(&NameCreator) -> K,
    ) -> impl Iterator<Item = (&UnresolvedName, &NameCreator)> {
        self.unresolved.iter().filter_map(move |unresolved| {
            self.creators
                .iter()
                .filter(|creator| creator.can_bind(&unresolved.name))
                .min_by_key(|creator| canonical_key(creator))
                .map(|creator| (unresolved, creator))
        })
    }
}
