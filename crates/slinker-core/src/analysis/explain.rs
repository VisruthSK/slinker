use crate::TargetEnvironment;
use crate::analysis::Graph;
use crate::analysis::LinkIr;
use crate::analysis::NodeId;
use crate::analysis::export::{
    GraphBlockerExport, GraphEdgeReasonExport, GraphNodeKindExport, GraphSourceExport,
    PackageIdentityExport, TargetIdentityExport, blockers, edge_reason, node_kind, root_identity,
    root_reason, semantic_node_ids, stable_source, target_identity,
};
use crate::ir::PackageRole;
use crate::package::{BindingName, PackageName};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::ops::Range;

pub const EXPLANATION_SCHEMA_VERSION: u32 = 1;

macro_rules! positions {
    ($($name:ident)*) => {$(
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
        )]
        #[serde(transparent)]
        pub struct $name(pub usize);
    )*};
}

positions!(PackagePosition MemberPosition ComponentPosition EdgePosition RootPosition);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplanationDag {
    pub schema_version: u32,
    pub root_package: PackageIdentityExport,
    pub target: TargetIdentityExport,
    pub packages: Vec<ExplanationPackage>,
    pub members: Vec<ExplanationMember>,
    pub roots: Vec<ExplanationRoot>,
    pub components: Vec<ExplanationComponent>,
    pub edges: Vec<ExplanationEdge>,
    pub projected_edges: Vec<ProjectedExplanationEdge>,
    pub diagnostics: Vec<GraphBlockerExport>,
    pub stats: ExplanationStats,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplanationMember {
    pub id: String,
    pub kind: GraphNodeKindExport,
    pub package: PackagePosition,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplanationComponent {
    pub members: Vec<MemberPosition>,
    pub cyclic: bool,
    pub class: PresentationClass,
    pub visibility: PresentationVisibility,
    pub root_causes: Vec<RootPosition>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub internal_evidence: Vec<ExplanationEvidence>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresentationClass {
    Binding,
    Package,
    Lifecycle,
    S3Registration,
    Native,
    Resource,
    Dataset,
    Closure,
    PrivateObject,
    ExternalBinding,
    Diagnostic,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresentationVisibility {
    Primary,
    Context,
    Transparent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplanationEdge {
    pub from: ComponentPosition,
    pub to: ComponentPosition,
    pub reasons: Vec<GraphEdgeReasonExport>,
    pub evidence: Vec<ExplanationEvidence>,
    pub crosses_package_boundary: bool,
    pub reachability_redundant: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ExplanationEvidence {
    pub from_member: MemberPosition,
    pub to_member: MemberPosition,
    pub reason: GraphEdgeReasonExport,
    pub detail: String,
    pub source: Option<GraphSourceExport>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ProjectedExplanationEdge {
    pub from: ComponentPosition,
    pub to: ComponentPosition,
    pub via: Vec<ComponentPosition>,
    pub edge_path: Vec<EdgePosition>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplanationRoot {
    pub member: MemberPosition,
    pub component: ComponentPosition,
    pub reasons: Vec<GraphEdgeReasonExport>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub unidentified_call: Option<ExplanationCall>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplanationCall {
    pub member: MemberPosition,
    pub callee: Option<BindingName>,
    pub source: Option<GraphSourceExport>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplanationPackage {
    pub name: PackageName,
    pub version: Option<String>,
    pub image_fingerprint: Option<String>,
    pub external: bool,
    pub retained_components: usize,
    pub retained_bindings: usize,
    pub root_causes: BTreeSet<RootPosition>,
    pub entry_bindings: BTreeSet<MemberPosition>,
    pub boundary_edges: BTreeSet<EdgePosition>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplanationStats {
    pub raw_nodes: usize,
    pub raw_edges: usize,
    pub components: usize,
    pub explanation_edges: usize,
    pub nontrivial_sccs: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplanationError(String);

impl fmt::Display for ExplanationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "internal error: {}", self.0)
    }
}

impl std::error::Error for ExplanationError {}

impl ExplanationDag {
    pub fn from_plan(
        plan: &LinkIr,
        target: &TargetEnvironment,
        root_name: &str,
    ) -> Result<Self, ExplanationError> {
        let root_package = root_identity(plan, root_name).map_err(ExplanationError)?;
        let graph = plan.provenance().graph();
        let node_ids = semantic_node_ids(graph).map_err(ExplanationError)?;
        let mut packages = explanation_packages(plan, graph, root_name)?;
        let nodes = NodesById::new(&node_ids);
        let members = explanation_members(graph, &node_ids, &nodes, &packages);
        let adjacency = adjacency(graph, &nodes);
        let component_members = strongly_connected_components(&adjacency);
        let mut component_of = vec![ComponentPosition(0); members.len()];
        for (component, positions) in component_members.iter().enumerate() {
            for &member in positions {
                component_of[member] = ComponentPosition(component);
            }
        }
        let mut components = component_members
            .into_iter()
            .map(|positions| {
                let (class, visibility) =
                    presentation(positions.iter().map(|&member| members[member].kind));
                ExplanationComponent {
                    cyclic: positions.len() > 1
                        || adjacency[positions[0]].binary_search(&positions[0]).is_ok(),
                    members: positions.into_iter().map(MemberPosition).collect(),
                    class,
                    visibility,
                    root_causes: Vec::new(),
                    internal_evidence: Vec::new(),
                }
            })
            .collect::<Vec<_>>();
        let mut edges = explanation_edges(
            plan,
            graph,
            &nodes,
            &members,
            &component_of,
            &mut components,
        );
        let paths = ComponentPaths::new(components.len(), &edges);
        mark_redundant_edges(&mut edges, &paths);
        let projected_edges = project_transparent_paths(&components, &paths);
        let roots = explanation_roots(plan, &nodes, &component_of)?;
        attribute_roots(&mut components, &paths, &roots);
        summarize_packages(&mut packages, &members, &components, &edges);

        let stats = ExplanationStats {
            raw_nodes: graph.nodes.len(),
            raw_edges: graph.edges.len(),
            components: components.len(),
            explanation_edges: edges.len(),
            nontrivial_sccs: components
                .iter()
                .filter(|component| component.cyclic)
                .count(),
        };
        Ok(Self {
            schema_version: EXPLANATION_SCHEMA_VERSION,
            root_package,
            target: target_identity(target),
            packages,
            members,
            roots,
            components,
            edges,
            projected_edges,
            diagnostics: blockers(plan, &node_ids),
            stats,
        })
    }
}

struct NodesById {
    in_order: Vec<usize>,
    position_of: Vec<MemberPosition>,
}

impl NodesById {
    fn new(node_ids: &[String]) -> Self {
        let mut in_order = (0..node_ids.len()).collect::<Vec<_>>();
        in_order.sort_unstable_by(|&left, &right| node_ids[left].cmp(&node_ids[right]));
        let mut position_of = vec![MemberPosition(0); in_order.len()];
        for (position, &node) in in_order.iter().enumerate() {
            position_of[node] = MemberPosition(position);
        }
        Self {
            in_order,
            position_of,
        }
    }

    fn position(&self, node: NodeId) -> MemberPosition {
        self.position_of[node.0]
    }
}

struct ComponentPaths {
    targets: Vec<usize>,
    first_edge: Vec<usize>,
}

impl ComponentPaths {
    fn new(components: usize, edges: &[ExplanationEdge]) -> Self {
        Self {
            targets: edges.iter().map(|edge| edge.to.0).collect(),
            first_edge: (0..=components)
                .map(|component| edges.partition_point(|edge| edge.from.0 < component))
                .collect(),
        }
    }

    fn edges_from(&self, component: usize) -> Range<usize> {
        self.first_edge[component]..self.first_edge[component + 1]
    }

    fn targets_of(&self, component: usize) -> &[usize] {
        &self.targets[self.edges_from(component)]
    }
}

struct VisitedNodes {
    last_walk: Vec<usize>,
    walk: usize,
}

impl VisitedNodes {
    fn new(count: usize) -> Self {
        Self {
            last_walk: vec![0; count],
            walk: 0,
        }
    }

    fn start_walk(&mut self) {
        self.walk += 1;
    }

    fn visit(&mut self, node: usize) -> bool {
        std::mem::replace(&mut self.last_walk[node], self.walk) != self.walk
    }

    fn contains(&self, node: usize) -> bool {
        self.last_walk[node] == self.walk
    }
}

fn explanation_members(
    graph: &Graph,
    node_ids: &[String],
    nodes: &NodesById,
    packages: &[ExplanationPackage],
) -> Vec<ExplanationMember> {
    let package_positions = packages
        .iter()
        .enumerate()
        .map(|(position, package)| (&package.name, PackagePosition(position)))
        .collect::<BTreeMap<_, _>>();
    nodes
        .in_order
        .iter()
        .map(|&node| ExplanationMember {
            id: node_ids[node].clone(),
            kind: node_kind(&graph.nodes[node].kind),
            package: package_positions[&graph.nodes[node].package],
        })
        .collect()
}

fn adjacency(graph: &Graph, nodes: &NodesById) -> Vec<Vec<usize>> {
    let mut adjacency = vec![Vec::new(); graph.nodes.len()];
    for edge in &graph.edges {
        adjacency[nodes.position(edge.from).0].push(nodes.position(edge.to).0);
    }
    for targets in &mut adjacency {
        targets.sort_unstable();
        targets.dedup();
    }
    adjacency
}

fn strongly_connected_components(adjacency: &[Vec<usize>]) -> Vec<Vec<usize>> {
    fn visit(node: usize, adjacency: &[Vec<usize>], seen: &mut [bool], order: &mut Vec<usize>) {
        if seen[node] {
            return;
        }
        seen[node] = true;
        for &next in &adjacency[node] {
            visit(next, adjacency, seen, order);
        }
        order.push(node);
    }
    fn assign(
        node: usize,
        reverse: &[Vec<usize>],
        component: usize,
        component_of: &mut [usize],
        members: &mut Vec<usize>,
    ) {
        if component_of[node] != usize::MAX {
            return;
        }
        component_of[node] = component;
        members.push(node);
        for &next in &reverse[node] {
            assign(next, reverse, component, component_of, members);
        }
    }

    let mut reverse = vec![Vec::new(); adjacency.len()];
    for (from, targets) in adjacency.iter().enumerate() {
        for &to in targets {
            reverse[to].push(from);
        }
    }
    let mut seen = vec![false; adjacency.len()];
    let mut order = Vec::with_capacity(adjacency.len());
    for node in 0..adjacency.len() {
        visit(node, adjacency, &mut seen, &mut order);
    }
    let mut component_of = vec![usize::MAX; adjacency.len()];
    let mut components = Vec::new();
    for node in order.into_iter().rev() {
        if component_of[node] != usize::MAX {
            continue;
        }
        let component = components.len();
        let mut members = Vec::new();
        assign(node, &reverse, component, &mut component_of, &mut members);
        members.sort_unstable();
        components.push(members);
    }
    components.sort_unstable();
    components
}

fn presentation(
    kinds: impl Iterator<Item = GraphNodeKindExport>,
) -> (PresentationClass, PresentationVisibility) {
    kinds
        .map(kind_presentation)
        .min_by_key(|(_, visibility)| *visibility)
        .unwrap_or((
            PresentationClass::Diagnostic,
            PresentationVisibility::Context,
        ))
}

fn kind_presentation(kind: GraphNodeKindExport) -> (PresentationClass, PresentationVisibility) {
    use PresentationVisibility::{Context, Primary, Transparent};
    match kind {
        GraphNodeKindExport::RBinding => (PresentationClass::Binding, Primary),
        GraphNodeKindExport::Package => (PresentationClass::Package, Primary),
        GraphNodeKindExport::TargetBinding => (PresentationClass::ExternalBinding, Primary),
        GraphNodeKindExport::Lifecycle => (PresentationClass::Lifecycle, Context),
        GraphNodeKindExport::S3Registration => (PresentationClass::S3Registration, Context),
        GraphNodeKindExport::NativeLibrary => (PresentationClass::Native, Context),
        GraphNodeKindExport::Resource => (PresentationClass::Resource, Context),
        GraphNodeKindExport::Dataset => (PresentationClass::Dataset, Context),
        GraphNodeKindExport::MissingPackage => (PresentationClass::Diagnostic, Context),
        GraphNodeKindExport::PackageMetadata => (PresentationClass::Other, Context),
        GraphNodeKindExport::Closure => (PresentationClass::Closure, Transparent),
        GraphNodeKindExport::PrivateBinding => (PresentationClass::PrivateObject, Transparent),
    }
}

fn explanation_edges(
    plan: &LinkIr,
    graph: &Graph,
    nodes: &NodesById,
    members: &[ExplanationMember],
    component_of: &[ComponentPosition],
    components: &mut [ExplanationComponent],
) -> Vec<ExplanationEdge> {
    let mut between = BTreeMap::<_, Vec<_>>::new();
    for edge in &graph.edges {
        let from_member = nodes.position(edge.from);
        let to_member = nodes.position(edge.to);
        let evidence = ExplanationEvidence {
            from_member,
            to_member,
            reason: edge_reason(
                edge,
                &graph.nodes[edge.from.0].kind,
                &graph.nodes[edge.to.0].kind,
            ),
            detail: edge.reason.clone(),
            source: stable_source(plan.sources(), edge.span.as_ref()),
        };
        let from = component_of[from_member.0];
        let to = component_of[to_member.0];
        if from == to {
            components[from.0].internal_evidence.push(evidence);
        } else {
            between.entry((from, to)).or_default().push(evidence);
        }
    }
    for component in &mut *components {
        component.internal_evidence.sort();
    }
    between
        .into_iter()
        .map(|((from, to), mut evidence)| {
            evidence.sort();
            let target_packages = component_packages(&components[to.0], members);
            ExplanationEdge {
                from,
                to,
                reasons: evidence
                    .iter()
                    .map(|item| item.reason)
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect(),
                evidence,
                crosses_package_boundary: !component_packages(&components[from.0], members)
                    .is_subset(&target_packages),
                reachability_redundant: false,
            }
        })
        .collect()
}

fn component_packages(
    component: &ExplanationComponent,
    members: &[ExplanationMember],
) -> BTreeSet<PackagePosition> {
    component
        .members
        .iter()
        .map(|member| members[member.0].package)
        .collect()
}

fn explanation_roots(
    plan: &LinkIr,
    nodes: &NodesById,
    component_of: &[ComponentPosition],
) -> Result<Vec<ExplanationRoot>, ExplanationError> {
    let mut roots = Vec::new();
    let provenance = plan.provenance();
    for &root in provenance.roots() {
        let node = provenance
            .nodes()
            .get(root.0)
            .ok_or_else(|| ExplanationError(format!("missing root node {}", root.0)))?;
        let reason = root_reason(&node.kind)
            .ok_or_else(|| ExplanationError(format!("unsupported root {:?}", node.kind)))?;
        let unidentified = provenance.unidentified_call_keeping(root);
        let reason = unidentified.map_or(reason, |_| GraphEdgeReasonExport::UnidentifiedCall);
        let member = nodes.position(root);
        roots.push(ExplanationRoot {
            member,
            component: component_of[member.0],
            reasons: vec![reason],
            unidentified_call: unidentified.map(|unidentified| {
                let (callee, span) = unidentified.call.clone().unzip();
                ExplanationCall {
                    member: nodes.position(unidentified.node),
                    callee,
                    source: stable_source(plan.sources(), span.as_ref()),
                }
            }),
        });
    }
    roots.sort_by_key(|root| root.member);
    roots.dedup_by_key(|root| root.member);
    Ok(roots)
}

fn attribute_roots(
    components: &mut [ExplanationComponent],
    paths: &ComponentPaths,
    roots: &[ExplanationRoot],
) {
    let mut visited = VisitedNodes::new(components.len());
    let mut pending = Vec::new();
    for (position, root) in roots.iter().enumerate() {
        visited.start_walk();
        pending.push(root.component.0);
        while let Some(component) = pending.pop() {
            if visited.visit(component) {
                components[component]
                    .root_causes
                    .push(RootPosition(position));
                pending.extend_from_slice(paths.targets_of(component));
            }
        }
    }
}

fn mark_redundant_edges(edges: &mut [ExplanationEdge], paths: &ComponentPaths) {
    let components = paths.first_edge.len() - 1;
    let mut reached_through_another = VisitedNodes::new(components);
    let mut pending = Vec::new();
    for from in 0..components {
        let outgoing = paths.edges_from(from);
        if outgoing.len() < 2 {
            continue;
        }
        reached_through_another.start_walk();
        for &next in paths.targets_of(from) {
            pending.extend_from_slice(paths.targets_of(next));
        }
        while let Some(component) = pending.pop() {
            if reached_through_another.visit(component) {
                pending.extend_from_slice(paths.targets_of(component));
            }
        }
        for edge in &mut edges[outgoing] {
            edge.reachability_redundant = reached_through_another.contains(edge.to.0);
        }
    }
}

fn project_transparent_paths(
    components: &[ExplanationComponent],
    paths: &ComponentPaths,
) -> Vec<ProjectedExplanationEdge> {
    let is_transparent =
        |component: usize| components[component].visibility == PresentationVisibility::Transparent;
    let mut projected = Vec::new();
    let mut visited = VisitedNodes::new(components.len());
    for source in 0..components.len() {
        if is_transparent(source) {
            continue;
        }
        visited.start_walk();
        let mut queue = VecDeque::new();
        for edge in paths.edges_from(source) {
            let next = paths.targets[edge];
            if is_transparent(next) && visited.visit(next) {
                queue.push_back((
                    next,
                    vec![ComponentPosition(next)],
                    vec![EdgePosition(edge)],
                ));
            }
        }
        while let Some((current, via, edge_path)) = queue.pop_front() {
            for edge in paths.edges_from(current) {
                let next = paths.targets[edge];
                let mut next_edges = edge_path.clone();
                next_edges.push(EdgePosition(edge));
                if !is_transparent(next) {
                    projected.push(ProjectedExplanationEdge {
                        from: ComponentPosition(source),
                        to: ComponentPosition(next),
                        via: via.clone(),
                        edge_path: next_edges,
                    });
                } else if visited.visit(next) {
                    let mut next_via = via.clone();
                    next_via.push(ComponentPosition(next));
                    queue.push_back((next, next_via, next_edges));
                }
            }
        }
    }
    projected.sort();
    projected
}

fn package_identities(
    plan: &LinkIr,
) -> Result<BTreeMap<PackageName, PackageIdentityExport>, ExplanationError> {
    let mut identities = BTreeMap::new();
    for (_, package) in plan.program().packages() {
        let package = package.identity();
        let identity = PackageIdentityExport {
            name: package.name.to_string(),
            version: package.version.to_string(),
            image_fingerprint: package.image_fingerprint.to_string(),
        };
        if let Some(existing) = identities.get(package.name.as_str())
            && existing != &identity
        {
            return Err(ExplanationError(format!(
                "conflicting installed identities for package `{}`",
                package.name
            )));
        }
        identities.insert(package.name.clone(), identity);
    }
    Ok(identities)
}

fn explanation_packages(
    plan: &LinkIr,
    graph: &Graph,
    root_name: &str,
) -> Result<Vec<ExplanationPackage>, ExplanationError> {
    let identities = package_identities(plan)?;
    let external = plan
        .program()
        .packages()
        .filter(|(_, package)| package.role() == PackageRole::External)
        .map(|(_, package)| &package.identity().name)
        .collect::<BTreeSet<_>>();
    let names = graph
        .nodes
        .iter()
        .map(|node| &node.package)
        .chain(external.iter().copied())
        .collect::<BTreeSet<_>>();
    let mut packages = names
        .into_iter()
        .map(|name| {
            let identity = identities.get(name);
            ExplanationPackage {
                name: name.clone(),
                version: identity.map(|identity| identity.version.clone()),
                image_fingerprint: identity.map(|identity| identity.image_fingerprint.clone()),
                external: external.contains(name),
                retained_components: 0,
                retained_bindings: 0,
                root_causes: BTreeSet::new(),
                entry_bindings: BTreeSet::new(),
                boundary_edges: BTreeSet::new(),
            }
        })
        .collect::<Vec<_>>();
    packages.sort_by_key(|package| package.name != root_name);
    Ok(packages)
}

fn summarize_packages(
    packages: &mut [ExplanationPackage],
    members: &[ExplanationMember],
    components: &[ExplanationComponent],
    edges: &[ExplanationEdge],
) {
    let is_binding = |member: MemberPosition| {
        matches!(
            members[member.0].kind,
            GraphNodeKindExport::RBinding | GraphNodeKindExport::TargetBinding
        )
    };
    for component in components {
        for package in component_packages(component, members) {
            let summary = &mut packages[package.0];
            summary.retained_components += 1;
            summary.root_causes.extend(&component.root_causes);
        }
        for &member in component
            .members
            .iter()
            .filter(|&&member| is_binding(member))
        {
            packages[members[member.0].package.0].retained_bindings += 1;
        }
    }
    for (position, edge) in edges.iter().enumerate() {
        for evidence in &edge.evidence {
            let entered = members[evidence.to_member.0].package;
            if members[evidence.from_member.0].package == entered {
                continue;
            }
            let summary = &mut packages[entered.0];
            summary.boundary_edges.insert(EdgePosition(position));
            if is_binding(evidence.to_member) {
                summary.entry_bindings.insert(evidence.to_member);
            }
        }
    }
}
