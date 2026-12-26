use super::load_classes::{ClassSource, LoadClasses, S3Method};
use crate::analysis::NodeId;
use crate::package::{BindingName, PackageId};
use crate::syntax::Span;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct StoredFunction(usize);

enum Timing {
    Unread,
    Stored(BTreeSet<StoredFunction>),
    Immediate,
}

impl Timing {
    fn merge(&mut self, other: Self) {
        match (&mut *self, other) {
            (Self::Immediate, _) | (_, Self::Unread) => {}
            (Self::Stored(known), Self::Stored(other)) => known.extend(other),
            (_, other) => *self = other,
        }
    }

    fn runs(&self, running: &BTreeSet<StoredFunction>) -> bool {
        match self {
            Self::Unread => false,
            Self::Stored(functions) => !functions.is_disjoint(running),
            Self::Immediate => true,
        }
    }
}

#[derive(Default)]
pub(super) struct Dependencies {
    edges: HashMap<NodeId, HashMap<NodeId, Timing>>,
    stored: Vec<Span>,
    active: HashMap<(PackageId, BindingName), BTreeSet<StoredFunction>>,
    dispatched: Vec<(S3Method, StoredFunction)>,
    registered: Vec<(S3Method, NodeId)>,
    registrations: HashSet<(NodeId, NodeId)>,
    created: HashMap<NodeId, HashMap<ClassSource, Timing>>,
    enclosure_reads: HashMap<(NodeId, PackageId), Timing>,
    member_calls: Vec<MemberExecution>,
    extracts_members_dynamically: bool,
}

pub(super) struct MemberExecution {
    pub(super) caller: NodeId,
    pub(super) receiver: NodeId,
    pub(super) span: Span,
    pub(super) members: Vec<NodeId>,
    pub(super) extraction_methods: Vec<BindingName>,
}

pub(super) enum StoredFunctionUse {
    Later,
    ActiveBinding(PackageId, BindingName),
    S3Method(S3Method),
}

pub(super) struct LoadReach {
    roots: Vec<NodeId>,
    nodes: HashSet<NodeId>,
    running: BTreeSet<StoredFunction>,
}

impl Dependencies {
    pub(super) fn registers_methods_while_running(&self) -> bool {
        !self.dispatched.is_empty()
    }

    pub(super) fn record(&mut self, from: NodeId, to: NodeId, span: Option<&Span>) {
        let reads_one_member = span.is_some_and(|span| {
            self.member_calls
                .iter()
                .any(|call| call.caller == from && call.receiver == to && call.span == *span)
        });
        let timing = if reads_one_member || self.registrations.contains(&(from, to)) {
            Timing::Unread
        } else {
            self.timing(span)
        };
        self.connect(from, to, timing);
    }

    fn timing(&self, span: Option<&Span>) -> Timing {
        match span.and_then(|span| self.stored_function(span)) {
            Some(function) => Timing::Stored(BTreeSet::from([function])),
            None => Timing::Immediate,
        }
    }

    fn connect(&mut self, from: NodeId, to: NodeId, timing: Timing) {
        self.edges
            .entry(from)
            .or_default()
            .entry(to)
            .or_insert(Timing::Unread)
            .merge(timing);
    }

    pub(super) fn call_member(&mut self, call: MemberExecution) {
        self.member_calls.push(call);
    }

    pub(super) fn extract_members_dynamically(&mut self) {
        self.extracts_members_dynamically = true;
    }

    pub(super) fn has_member_calls(&self) -> bool {
        !self.member_calls.is_empty()
    }

    pub(super) fn settle_member_calls(&mut self, is_method: impl Fn(&BindingName) -> bool) {
        for call in std::mem::take(&mut self.member_calls) {
            let run = if self.extracts_members_dynamically
                || call.extraction_methods.iter().any(&is_method)
            {
                vec![call.receiver]
            } else {
                call.members
            };
            for target in run {
                self.connect(call.caller, target, self.timing(Some(&call.span)));
            }
        }
    }

    pub(super) fn store_function(&mut self, function: Span, usage: StoredFunctionUse) {
        let position = self.stored.iter().position(|known| *known == function);
        let stored = StoredFunction(position.unwrap_or(self.stored.len()));
        if position.is_none() {
            self.stored.push(function);
        }
        match usage {
            StoredFunctionUse::Later => {}
            StoredFunctionUse::ActiveBinding(package, binding) => {
                self.active
                    .entry((package, binding))
                    .or_default()
                    .insert(stored);
            }
            StoredFunctionUse::S3Method(method) => self.dispatched.push((method, stored)),
        }
    }

    pub(super) fn register_method(
        &mut self,
        activation: NodeId,
        node: NodeId,
        generic: &str,
        class: &str,
    ) {
        self.registrations.insert((activation, node));
        self.registered.push((S3Method::new(generic, class), node));
    }

    pub(super) fn create_class(&mut self, node: NodeId, source: ClassSource, span: Option<&Span>) {
        let timing = self.timing(span);
        self.created
            .entry(node)
            .or_default()
            .entry(source)
            .or_insert(Timing::Unread)
            .merge(timing);
    }

    pub(super) fn is_active(&self, package: PackageId, binding: &BindingName) -> bool {
        self.active.contains_key(&(package, binding.clone()))
    }

    pub(super) fn read_enclosure(&mut self, node: NodeId, package: PackageId, span: &Span) {
        let timing = self.timing(Some(span));
        self.enclosure_reads
            .entry((node, package))
            .or_insert(Timing::Unread)
            .merge(timing);
    }

    fn run_through_enclosures(
        &self,
        nodes: &HashSet<NodeId>,
        running: &BTreeSet<StoredFunction>,
    ) -> BTreeSet<StoredFunction> {
        let packages = self
            .enclosure_reads
            .iter()
            .filter(|((node, _), timing)| nodes.contains(node) && timing.runs(running))
            .map(|((_, package), _)| *package)
            .collect::<HashSet<_>>();
        self.active
            .iter()
            .filter(|((package, _), _)| packages.contains(package))
            .flat_map(|(_, functions)| functions)
            .copied()
            .collect()
    }

    pub(super) fn users(&self, targets: &HashSet<NodeId>) -> HashSet<NodeId> {
        self.edges
            .iter()
            .filter(|(_, successors)| successors.keys().any(|node| targets.contains(node)))
            .map(|(node, _)| *node)
            .collect()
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
        classes_from: impl Fn(&BTreeSet<ClassSource>) -> LoadClasses,
    ) -> LoadReach {
        let mut running = BTreeSet::new();
        let mut roots = hooks.to_vec();
        loop {
            let nodes = self.reach(&roots, &running);
            let known = (running.len(), roots.len());
            if !hooks.is_empty() {
                let sources = nodes
                    .iter()
                    .filter_map(|node| self.created.get(node))
                    .flatten()
                    .filter(|(_, timing)| timing.runs(&running))
                    .map(|(source, _)| source.clone())
                    .collect::<BTreeSet<_>>();
                let classes = classes_from(&sources);
                roots.extend(
                    self.registered
                        .iter()
                        .filter(|(method, node)| classes.can_run(method) && !nodes.contains(node))
                        .map(|(_, node)| *node)
                        .collect::<BTreeSet<_>>(),
                );
                running.extend(
                    self.dispatched
                        .iter()
                        .filter(|(method, _)| classes.can_run(method))
                        .map(|(_, function)| *function),
                );
            }
            running.extend(
                nodes
                    .iter()
                    .filter_map(|node| self.active.get(&binding_of(*node)?))
                    .flatten(),
            );
            running.extend(self.run_through_enclosures(&nodes, &running));
            if (running.len(), roots.len()) == known {
                return LoadReach {
                    roots,
                    nodes,
                    running,
                };
            }
        }
    }

    pub(super) fn runs_at_load(&self, reach: &LoadReach, node: NodeId, span: &Span) -> bool {
        reach.nodes.contains(&node)
            && self
                .stored_function(span)
                .is_none_or(|function| reach.running.contains(&function))
    }

    pub(super) fn load_chains<L: Ord>(
        &self,
        reach: &LoadReach,
        label: impl Fn(NodeId) -> L,
    ) -> HashMap<NodeId, NodeId> {
        let mut hooks = reach.roots.clone();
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
                .filter(|(_, timing)| timing.runs(&reach.running))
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
        reach: &LoadReach,
        label: impl Fn(NodeId) -> String,
        binding_of: impl Fn(NodeId) -> Option<(PackageId, BindingName)>,
        classes_from: impl Fn(&BTreeSet<ClassSource>) -> LoadClasses,
        observations: impl Iterator<Item = (NodeId, String, Span)>,
    ) -> serde_json::Value {
        let stored_in = |timing: &Timing| match timing {
            Timing::Unread => None,
            Timing::Stored(functions) => Some(
                functions
                    .iter()
                    .map(|function| function.0)
                    .collect::<Vec<_>>(),
            ),
            Timing::Immediate => Some(Vec::new()),
        };
        let opens = |source: &ClassSource| {
            matches!(
                classes_from(&BTreeSet::from([source.clone()])),
                LoadClasses::Any
            )
        };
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
                "runs_when_read": binding_of(*node)
                    .and_then(|binding| self.active.get(&binding))
                    .into_iter()
                    .flatten()
                    .map(|function| function.0)
                    .collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "edges": self.edges.iter().flat_map(|(from, next)| next.iter().filter_map(|(to, timing)| {
                let stored_in = stored_in(timing)?;
                Some(serde_json::json!({"from": from.0, "to": to.0, "stored_in": stored_in}))
            })).chain(hooks.iter().flat_map(|hook| {
                reach.roots.iter().skip(hooks.len()).map(|method| {
                    serde_json::json!({"from": hook.0, "to": method.0, "stored_in": []})
                })
            })).collect::<Vec<_>>(),
            "running": self.dispatched.iter()
                .filter(|(_, function)| reach.running.contains(function))
                .map(|(_, function)| function.0)
                .collect::<Vec<_>>(),
            "open_sources": self.created.iter().flat_map(|(node, sources)| {
                sources.iter().filter(|(source, _)| opens(source)).filter_map(|(source, timing)| {
                    Some(serde_json::json!({
                        "node": node.0,
                        "source": source.label(),
                        "stored_in": stored_in(timing)?,
                    }))
                })
            }).collect::<Vec<_>>(),
            "effects": observations.map(|(node, operation, span)| serde_json::json!({
                "node": node.0,
                "operation": operation,
                "stored_in": self.stored_function(&span).map(|function| function.0),
            })).collect::<Vec<_>>(),
        })
    }

    fn reach(&self, starts: &[NodeId], running: &BTreeSet<StoredFunction>) -> HashSet<NodeId> {
        let mut seen = HashSet::new();
        let mut stack = starts.to_vec();
        while let Some(node) = stack.pop() {
            if seen.insert(node) {
                stack.extend(
                    self.edges
                        .get(&node)
                        .into_iter()
                        .flatten()
                        .filter(|(_, timing)| timing.runs(running))
                        .map(|(next, _)| *next),
                );
            }
        }
        seen
    }

    fn stored_function(&self, span: &Span) -> Option<StoredFunction> {
        self.stored
            .iter()
            .enumerate()
            .filter(|(_, function)| function.contains(span))
            .min_by_key(|(_, function)| function.end - function.start)
            .map(|(position, _)| StoredFunction(position))
    }
}
