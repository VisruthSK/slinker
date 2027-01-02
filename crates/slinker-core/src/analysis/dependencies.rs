use crate::analysis::NodeId;
use crate::package::{BindingName, PackageId};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(super) struct Dependencies {
    edges: HashMap<NodeId, HashSet<NodeId>>,
    active_bindings: HashSet<(PackageId, BindingName)>,
}

impl Dependencies {
    pub(super) fn record(&mut self, from: NodeId, to: NodeId) {
        self.edges.entry(from).or_default().insert(to);
    }

    pub(super) fn make_active(&mut self, package: PackageId, binding: BindingName) {
        self.active_bindings.insert((package, binding));
    }

    pub(super) fn is_active(&self, package: PackageId, binding: &BindingName) -> bool {
        self.active_bindings.contains(&(package, binding.clone()))
    }
}
