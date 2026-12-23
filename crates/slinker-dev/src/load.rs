use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

struct Node {
    label: String,
    runs_when_read: Vec<u64>,
}

struct Effect {
    node: u64,
    operation: String,
    stored_in: Option<u64>,
}

struct Edge {
    to: u64,
    stored_in: Vec<u64>,
}

impl Edge {
    fn runs(&self, running: &BTreeSet<u64>) -> bool {
        self.stored_in.is_empty()
            || self
                .stored_in
                .iter()
                .any(|function| running.contains(function))
    }
}

pub struct LoadGraph {
    hooks: Vec<u64>,
    nodes: HashMap<u64, Node>,
    edges: HashMap<u64, Vec<Edge>>,
    effects: Vec<Effect>,
    running: BTreeSet<u64>,
    open_sources: Vec<OpenSource>,
}

struct OpenSource {
    node: u64,
    label: String,
    stored_in: BTreeSet<u64>,
}

#[derive(Clone)]
pub struct Cut {
    pub written: String,
    from: Regex,
    to: Regex,
}

impl std::str::FromStr for Cut {
    type Err = String;

    fn from_str(written: &str) -> Result<Self, String> {
        let (from, to) = written
            .split_once('>')
            .ok_or("expected FROM>TO, where * matches anything")?;
        let glob = |pattern: &str| {
            Regex::new(&format!(
                "^{}$",
                regex::escape(pattern.trim()).replace(r"\*", ".*")
            ))
            .map_err(|error| error.to_string())
        };
        Ok(Self {
            written: written.to_owned(),
            from: glob(from)?,
            to: glob(to)?,
        })
    }
}

pub struct Reached<'a> {
    pub nodes: usize,
    pub reads_active: Vec<&'a str>,
    pub effects: Vec<(&'a str, &'a str)>,
    pub open_sources: Vec<(&'a str, &'a str)>,
}

impl LoadGraph {
    pub fn read(document: &Value) -> Option<Self> {
        let list = |name: &str| document[name].as_array();
        let functions =
            |value: &Value| Some(value.as_array()?.iter().filter_map(Value::as_u64).collect());
        let mut edges = HashMap::<u64, Vec<Edge>>::new();
        for edge in list("edges")? {
            edges.entry(edge["from"].as_u64()?).or_default().push(Edge {
                to: edge["to"].as_u64()?,
                stored_in: functions(&edge["stored_in"])?,
            });
        }
        Some(Self {
            hooks: list("hooks")?.iter().filter_map(Value::as_u64).collect(),
            nodes: list("nodes")?
                .iter()
                .filter_map(|node| {
                    Some((
                        node["id"].as_u64()?,
                        Node {
                            label: node["label"].as_str()?.to_owned(),
                            runs_when_read: functions(&node["runs_when_read"])?,
                        },
                    ))
                })
                .collect(),
            edges,
            running: functions(&document["running"])?.into_iter().collect(),
            open_sources: list("open_sources")?
                .iter()
                .filter_map(|source| {
                    Some(OpenSource {
                        node: source["node"].as_u64()?,
                        label: source["source"].as_str()?.to_owned(),
                        stored_in: functions(&source["stored_in"])?.into_iter().collect(),
                    })
                })
                .collect(),
            effects: list("effects")?
                .iter()
                .filter_map(|effect| {
                    Some(Effect {
                        node: effect["node"].as_u64()?,
                        operation: effect["operation"].as_str()?.to_owned(),
                        stored_in: effect["stored_in"].as_u64(),
                    })
                })
                .collect(),
        })
    }

    pub fn reach(&self, cuts: &[&Cut]) -> Reached<'_> {
        self.reach_without(|from, to| {
            cuts.iter().any(|cut| {
                cut.from.is_match(&self.nodes[&from].label)
                    && cut.to.is_match(&self.nodes[&to].label)
            })
        })
    }

    fn reach_without(&self, is_cut: impl Fn(u64, u64) -> bool) -> Reached<'_> {
        let (nodes, running) = self.walk(&is_cut);
        let mut reads_active = nodes
            .iter()
            .filter(|node| !self.nodes[node].runs_when_read.is_empty())
            .map(|node| self.nodes[node].label.as_str())
            .collect::<Vec<_>>();
        reads_active.sort_unstable();
        Reached {
            nodes: nodes.len(),
            reads_active,
            open_sources: self
                .open_sources
                .iter()
                .filter(|source| {
                    nodes.contains(&source.node)
                        && (source.stored_in.is_empty() || !source.stored_in.is_disjoint(&running))
                })
                .map(|source| {
                    (
                        source.label.as_str(),
                        self.nodes[&source.node].label.as_str(),
                    )
                })
                .collect(),
            effects: self
                .effects
                .iter()
                .filter(|effect| {
                    nodes.contains(&effect.node)
                        && effect
                            .stored_in
                            .is_none_or(|function| running.contains(&function))
                })
                .map(|effect| {
                    (
                        effect.operation.as_str(),
                        self.nodes[&effect.node].label.as_str(),
                    )
                })
                .collect(),
        }
    }

    fn walk(&self, is_cut: &impl Fn(u64, u64) -> bool) -> (HashSet<u64>, BTreeSet<u64>) {
        let mut running = self.running.clone();
        loop {
            let nodes = self.walk_while(is_cut, &running);
            let known = running.len();
            running.extend(
                nodes
                    .iter()
                    .flat_map(|node| &self.nodes[node].runs_when_read),
            );
            if running.len() == known {
                return (nodes, running);
            }
        }
    }

    fn walk_while(
        &self,
        is_cut: &impl Fn(u64, u64) -> bool,
        running: &BTreeSet<u64>,
    ) -> HashSet<u64> {
        let mut seen = HashSet::new();
        let mut pending = self.hooks.clone();
        while let Some(node) = pending.pop() {
            if seen.insert(node) {
                pending.extend(
                    self.edges
                        .get(&node)
                        .into_iter()
                        .flatten()
                        .filter(|edge| edge.runs(running) && !is_cut(node, edge.to))
                        .map(|edge| edge.to),
                );
            }
        }
        seen
    }

    fn is_cut(&self, cuts: &[Cut], from: u64, to: u64) -> bool {
        cuts.iter().any(|cut| {
            cut.from.is_match(&self.nodes[&from].label) && cut.to.is_match(&self.nodes[&to].label)
        })
    }

    pub fn reached_labels(&self, cuts: &[Cut]) -> Vec<&str> {
        let is_cut = |from: u64, to: u64| self.is_cut(cuts, from, to);
        let (nodes, _) = self.walk(&is_cut);
        let mut labels = nodes
            .iter()
            .map(|node| self.nodes[node].label.as_str())
            .collect::<Vec<_>>();
        labels.sort_unstable();
        labels
    }

    pub fn path_to(&self, cuts: &[Cut], label: &str) -> Option<Vec<&str>> {
        let is_cut = |from: u64, to: u64| self.is_cut(cuts, from, to);
        let (_, running) = self.walk(&is_cut);
        [BTreeSet::new(), running].iter().find_map(|running| {
            let mut from = HashMap::new();
            let mut pending = VecDeque::from(self.hooks.clone());
            let mut seen = self.hooks.iter().copied().collect::<HashSet<_>>();
            while let Some(node) = pending.pop_front() {
                if self.nodes[&node].label == label {
                    let mut path = vec![label_of(self, node)];
                    let mut current = node;
                    while let Some(previous) = from.get(&current) {
                        path.push(label_of(self, *previous));
                        current = *previous;
                    }
                    path.reverse();
                    return Some(path);
                }
                for edge in self.edges.get(&node).into_iter().flatten() {
                    if edge.runs(running) && !is_cut(node, edge.to) && seen.insert(edge.to) {
                        from.insert(edge.to, node);
                        pending.push_back(edge.to);
                    }
                }
            }
            None
        })
    }

    pub fn gateways(&self) -> Vec<(usize, &str)> {
        let total = self.reach(&[]).effects.len();
        let mut gateways = self
            .nodes
            .iter()
            .filter(|(id, _)| !self.hooks.contains(id))
            .map(|(id, node)| {
                let left = self.reach_without(|_, to| to == *id).effects.len();
                (total - left, node.label.as_str())
            })
            .filter(|(cleared, _)| *cleared > 0)
            .collect::<Vec<_>>();
        gateways.sort_unstable_by(|left, right| right.0.cmp(&left.0).then(left.1.cmp(right.1)));
        gateways
    }
}

fn label_of(graph: &LoadGraph, node: u64) -> &str {
    graph.nodes[&node].label.as_str()
}

pub fn report(graph: &LoadGraph, cuts: &[Cut]) {
    let line = |label: &str, reached: &Reached<'_>| {
        let mut operations = BTreeMap::<&str, usize>::new();
        for (operation, _) in &reached.effects {
            *operations.entry(operation).or_default() += 1;
        }
        let operations = operations
            .iter()
            .map(|(operation, count)| format!("{operation} {count}"))
            .collect::<Vec<_>>()
            .join(", ");
        println!(
            "{:>4} effects {:>5} nodes  {label}  [{operations}]",
            reached.effects.len(),
            reached.nodes
        );
    };
    let open_sources = |reached: &Reached<'_>| {
        let mut sources = BTreeMap::<&str, BTreeSet<&str>>::new();
        for (source, node) in &reached.open_sources {
            sources.entry(source).or_default().insert(node);
        }
        if !sources.is_empty() {
            println!("\nevery registered method counts because of:");
        }
        for (source, nodes) in sources {
            let nodes = nodes.into_iter().collect::<Vec<_>>();
            println!("     {source} in {}", nodes.join(", "));
        }
    };
    let now = graph.reach(&[]);
    line("now", &now);
    if !now.reads_active.is_empty() {
        println!(
            "     active bindings load reads, whose functions run: {}",
            now.reads_active.join(", ")
        );
    }
    if cuts.is_empty() {
        open_sources(&now);
        println!("\ncleared by never reaching one node:");
        for (cleared, label) in graph.gateways().into_iter().take(15) {
            println!("{cleared:>4} {label}");
        }
        return;
    }
    for cut in cuts {
        line(&format!("cut {}", cut.written), &graph.reach(&[cut]));
    }
    let all = cuts.iter().collect::<Vec<_>>();
    if cuts.len() > 1 {
        for skipped in cuts {
            let rest = cuts
                .iter()
                .filter(|cut| !std::ptr::eq(*cut, skipped))
                .collect::<Vec<_>>();
            line(
                &format!("all except {}", skipped.written),
                &graph.reach(&rest),
            );
        }
        line("all cuts", &graph.reach(&all));
    }
    let left = graph.reach(&all);
    open_sources(&left);
    println!("\nleft after all cuts:");
    for (operation, label) in left.effects.iter().take(20) {
        println!("  {operation} in {label}");
    }
}
