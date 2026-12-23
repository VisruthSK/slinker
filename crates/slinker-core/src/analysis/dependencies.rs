use crate::analysis::NodeId;
use crate::package::{BindingName, PackageId};
use crate::syntax::Span;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Timing {
    Stored,
    Immediate,
}

#[derive(Default)]
pub(super) struct Dependencies {
    edges: HashMap<NodeId, HashMap<NodeId, Timing>>,
    stored: Vec<Span>,
    active: HashSet<(PackageId, BindingName)>,
}

pub(super) struct LoadReach {
    nodes: HashSet<NodeId>,
    runs_stored: bool,
}

impl Dependencies {
    pub(super) fn record(&mut self, from: NodeId, to: NodeId, span: Option<&Span>) {
        let timing = if span.is_some_and(|span| self.is_stored(span)) {
            Timing::Stored
        } else {
            Timing::Immediate
        };
        let known = self
            .edges
            .entry(from)
            .or_default()
            .entry(to)
            .or_insert(timing);
        if timing == Timing::Immediate {
            *known = timing;
        }
    }

    pub(super) fn store_function(
        &mut self,
        function: Span,
        active: Option<(PackageId, BindingName)>,
    ) {
        if !self.stored.contains(&function) {
            self.stored.push(function);
        }
        self.active.extend(active);
    }

    pub(super) fn successors(&self, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        self.edges
            .get(&node)
            .into_iter()
            .flat_map(|successors| successors.keys().copied())
    }

    pub(super) fn load_reach(
        &self,
        hooks: &[NodeId],
        binding_of: impl Fn(NodeId) -> Option<(PackageId, BindingName)>,
    ) -> LoadReach {
        let nodes = self.reach(hooks, |timing| timing == Timing::Immediate);
        let reads_active = nodes
            .iter()
            .filter_map(|node| binding_of(*node))
            .any(|binding| self.active.contains(&binding));
        if reads_active {
            LoadReach {
                nodes: self.reach(hooks, |_| true),
                runs_stored: true,
            }
        } else {
            LoadReach {
                nodes,
                runs_stored: false,
            }
        }
    }

    pub(super) fn runs_at_load(&self, reach: &LoadReach, node: NodeId, span: &Span) -> bool {
        reach.nodes.contains(&node) && (reach.runs_stored || !self.is_stored(span))
    }

    fn reach(&self, starts: &[NodeId], follow: impl Fn(Timing) -> bool) -> HashSet<NodeId> {
        let mut seen = HashSet::new();
        let mut stack = starts.to_vec();
        while let Some(node) = stack.pop() {
            if seen.insert(node) {
                stack.extend(
                    self.edges
                        .get(&node)
                        .into_iter()
                        .flatten()
                        .filter(|(_, timing)| follow(**timing))
                        .map(|(next, _)| *next),
                );
            }
        }
        seen
    }

    fn is_stored(&self, span: &Span) -> bool {
        self.stored.iter().any(|function| function.contains(span))
    }
}
