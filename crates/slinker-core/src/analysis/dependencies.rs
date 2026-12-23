use crate::analysis::NodeId;
use crate::package::{BindingName, PackageId};
use crate::syntax::Span;
use std::collections::{HashMap, HashSet, VecDeque};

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

    pub(super) fn load_chains<L: Ord>(
        &self,
        hooks: &[NodeId],
        reach: &LoadReach,
        label: impl Fn(NodeId) -> L,
    ) -> HashMap<NodeId, NodeId> {
        let mut hooks = hooks.to_vec();
        hooks.sort_by_cached_key(|node| label(*node));
        let mut reached_from = HashMap::new();
        let mut seen = hooks.iter().copied().collect::<HashSet<_>>();
        let mut queue = VecDeque::from(hooks);
        while let Some(node) = queue.pop_front() {
            let mut next = self
                .edges
                .get(&node)
                .into_iter()
                .flatten()
                .filter(|(_, timing)| reach.runs_stored || **timing == Timing::Immediate)
                .map(|(next, _)| *next)
                .collect::<Vec<_>>();
            next.sort_by_cached_key(|node| label(*node));
            for next in next {
                if seen.insert(next) {
                    reached_from.insert(next, node);
                    queue.push_back(next);
                }
            }
        }
        reached_from
    }

    #[cfg(feature = "profile")]
    pub(super) fn load_graph(
        &self,
        hooks: &[NodeId],
        label: impl Fn(NodeId) -> String,
        binding_of: impl Fn(NodeId) -> Option<(PackageId, BindingName)>,
        observations: impl Iterator<Item = (NodeId, String, Span)>,
    ) -> serde_json::Value {
        let nodes = self
            .edges
            .iter()
            .flat_map(|(from, next)| std::iter::once(from).chain(next.keys()))
            .chain(hooks)
            .copied()
            .collect::<HashSet<_>>();
        serde_json::json!({
            "hooks": hooks.iter().map(|node| node.0).collect::<Vec<_>>(),
            "nodes": nodes.iter().map(|node| serde_json::json!({
                "id": node.0,
                "label": label(*node),
                "active": binding_of(*node).is_some_and(|binding| self.active.contains(&binding)),
            })).collect::<Vec<_>>(),
            "edges": self.edges.iter().flat_map(|(from, next)| next.iter().map(|(to, timing)| {
                serde_json::json!({"from": from.0, "to": to.0, "stored": *timing == Timing::Stored})
            })).collect::<Vec<_>>(),
            "effects": observations.map(|(node, operation, span)| serde_json::json!({
                "node": node.0,
                "operation": operation,
                "stored": self.is_stored(&span),
            })).collect::<Vec<_>>(),
        })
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
