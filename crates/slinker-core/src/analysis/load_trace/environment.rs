use super::value::{DispatchClasses, Value};
use crate::package::{Atom, ClassName, EnvironmentLabel, PackageId};
use crate::syntax::Span;
use crate::syntax::code::Code;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) struct EnvironmentId(usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) struct FrameId(pub(super) usize);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Place {
    Namespace(PackageId),
    Base,
    Global,
    Empty,
    Private(PackageId, EnvironmentLabel),
    Frame(FrameId),
    Created(FrameId, Option<Span>, Atom),
    Outside,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Openness {
    Closed,
    MayHoldAnything,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Argument {
    pub(super) name: Option<Atom>,
    pub(super) content: Content,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Content {
    Waiting(Arc<Promise>),
    Known(Value),
    AnyNumberOf(Value),
    Empty,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Promise {
    pub(super) code: Code,
    pub(super) environment: EnvironmentId,
    pub(super) frame: Option<FrameId>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Binding {
    pub(super) promises: Vec<Arc<Promise>>,
    pub(super) argument: Value,
    pub(super) value: Value,
    pub(super) computed_by: Value,
    pub(super) is_argument: bool,
    pub(super) may_be_missing: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Current {
    Argument,
    Value(Value),
}

#[derive(Clone, Debug)]
pub(super) struct Flow {
    pub(super) current: BTreeMap<Atom, Current>,
    pub(super) version: u64,
    pub(super) promises_running: usize,
}

#[derive(Debug)]
pub(super) struct Environment {
    pub(super) place: Place,
    pub(super) parent: Option<EnvironmentId>,
    pub(super) bindings: BTreeMap<Atom, Binding>,
    pub(super) under_unknown_names: Value,
    pub(super) openness: Openness,
    pub(super) classes: Vec<Vec<ClassName>>,
    pub(super) attributes: Value,
    pub(super) flow: Option<Flow>,
    pub(super) shared: BTreeSet<Atom>,
    pub(super) assigned: BTreeSet<Atom>,
    pub(super) removed: BTreeSet<Atom>,
    pub(super) dots: Option<Vec<Argument>>,
    pub(super) may_change_dispatch: bool,
}

const DISPATCH_VARIABLES: [&str; 6] = [
    ".Class",
    ".Generic",
    ".GenericCallEnv",
    ".GenericDefEnv",
    ".Group",
    ".Method",
];

#[derive(Default)]
pub(super) struct Environments {
    all: Vec<Environment>,
    places: HashMap<Place, EnvironmentId>,
    pub(super) changed: bool,
}

impl Argument {
    pub(super) fn known(value: Value) -> Self {
        Self {
            name: None,
            content: Content::Known(value),
        }
    }

    pub(super) fn named(name: &str, value: Value) -> Self {
        Self {
            name: Some(name.into()),
            content: Content::Known(value),
        }
    }

    pub(super) fn any_number_of(value: Value) -> Self {
        Self {
            name: None,
            content: Content::AnyNumberOf(value),
        }
    }
}

impl Environments {
    pub(super) fn at(&mut self, place: Place, parent: Option<EnvironmentId>) -> EnvironmentId {
        if let Some(known) = self.places.get(&place) {
            return *known;
        }
        let id = EnvironmentId(self.all.len());
        let openness = if place == Place::Outside {
            Openness::MayHoldAnything
        } else {
            Openness::Closed
        };
        self.all.push(Environment {
            place: place.clone(),
            parent,
            bindings: BTreeMap::new(),
            under_unknown_names: Value::impossible(),
            openness,
            classes: Vec::new(),
            attributes: Value::impossible(),
            flow: None,
            shared: BTreeSet::new(),
            assigned: BTreeSet::new(),
            removed: BTreeSet::new(),
            dots: None,
            may_change_dispatch: false,
        });
        self.places.insert(place, id);
        id
    }

    pub(super) fn known_at(&self, place: &Place) -> Option<EnvironmentId> {
        self.places.get(place).copied()
    }

    pub(super) fn get(&self, id: EnvironmentId) -> &Environment {
        &self.all[id.0]
    }

    pub(super) fn get_mut(&mut self, id: EnvironmentId) -> &mut Environment {
        &mut self.all[id.0]
    }

    pub(super) fn ancestors(&self, id: EnvironmentId) -> impl Iterator<Item = EnvironmentId> + '_ {
        std::iter::successors(Some(id), |id| self.get(*id).parent)
    }

    pub(super) fn open(&mut self, id: EnvironmentId, openness: Openness) {
        let environment = &mut self.all[id.0];
        if environment.openness < openness {
            environment.openness = openness;
            self.changed = true;
        }
    }

    pub(super) fn share(&mut self, id: EnvironmentId, name: &Atom) {
        let environment = &mut self.all[id.0];
        if !matches!(environment.place, Place::Frame(_)) || environment.shared.contains(name) {
            return;
        }
        environment.shared.insert(name.clone());
        if let Some(flow) = &mut environment.flow {
            flow.current.remove(name);
        }
        self.changed = true;
    }

    pub(super) fn share_all(&mut self, id: EnvironmentId) {
        let names = self.get(id).bindings.keys().cloned().collect::<Vec<_>>();
        for name in names {
            self.share(id, &name);
        }
    }

    pub(super) fn assign_sometime(
        &mut self,
        domain: &DispatchClasses,
        id: EnvironmentId,
        name: &Atom,
        value: &Value,
    ) {
        if DISPATCH_VARIABLES.contains(&name.as_str()) {
            self.change_dispatch(id);
        }
        self.share(id, name);
        self.widen_binding(domain, id, name, value);
    }

    pub(super) fn describe_dispatch(
        &mut self,
        domain: &DispatchClasses,
        id: EnvironmentId,
        generic: &Atom,
    ) {
        for (name, value) in [
            (".Generic", Value::string(generic.clone())),
            (".Class", Value::plain()),
        ] {
            let name = name.into();
            self.share(id, &name);
            self.widen_binding(domain, id, &name, &value);
        }
    }

    pub(super) fn computed_names(&self, id: EnvironmentId) -> Vec<Atom> {
        self.get(id)
            .bindings
            .iter()
            .filter(|(_, binding)| !binding.computed_by.is_impossible())
            .map(|(name, _)| name.clone())
            .collect()
    }

    fn change_dispatch(&mut self, id: EnvironmentId) {
        let environment = &mut self.all[id.0];
        self.changed |= !environment.may_change_dispatch;
        environment.may_change_dispatch = true;
    }

    pub(super) fn assign_under_unknown_name(
        &mut self,
        domain: &DispatchClasses,
        id: EnvironmentId,
        value: &Value,
    ) {
        self.share_all(id);
        self.change_dispatch(id);
        let environment = &mut self.all[id.0];
        let joined = domain.join(&environment.under_unknown_names, value);
        if !joined.is_same_as(&environment.under_unknown_names) {
            environment.under_unknown_names = joined;
            self.changed = true;
        }
    }

    pub(super) fn assign_now(
        &mut self,
        domain: &DispatchClasses,
        id: EnvironmentId,
        name: &Atom,
        value: &Value,
    ) {
        if DISPATCH_VARIABLES.contains(&name.as_str()) {
            self.change_dispatch(id);
        }
        self.widen_binding(domain, id, name, value);
        let environment = &mut self.all[id.0];
        environment.assigned.insert(name.clone());
        if let Some(flow) = &mut environment.flow {
            flow.version += 1;
            if !environment.shared.contains(name) {
                flow.current
                    .insert(name.clone(), Current::Value(value.clone()));
            }
        }
    }

    fn widen_binding(
        &mut self,
        domain: &DispatchClasses,
        id: EnvironmentId,
        name: &Atom,
        value: &Value,
    ) {
        let binding = self.all[id.0].bindings.entry(name.clone()).or_default();
        let joined = domain.join(&binding.value, value);
        if !joined.is_same_as(&binding.value) {
            binding.value = joined;
            self.changed = true;
        }
    }

    pub(super) fn bind_argument(
        &mut self,
        domain: &DispatchClasses,
        id: EnvironmentId,
        name: &Atom,
        content: &Content,
    ) {
        self.all[id.0]
            .bindings
            .entry(name.clone())
            .or_default()
            .is_argument = true;
        match content {
            Content::Waiting(promise) => {
                let binding = self.all[id.0].bindings.entry(name.clone()).or_default();
                if !binding.promises.contains(promise) {
                    binding.promises.push(Arc::clone(promise));
                    self.changed = true;
                }
            }
            Content::Known(value) => self.widen_argument(domain, id, name, value),
            Content::AnyNumberOf(value) => {
                self.widen_argument(domain, id, name, value);
                self.bind_missing(id, name);
            }
            Content::Empty => self.bind_missing(id, name),
        }
    }

    fn widen_argument(
        &mut self,
        domain: &DispatchClasses,
        id: EnvironmentId,
        name: &Atom,
        value: &Value,
    ) {
        self.widen_binding(domain, id, name, value);
        let binding = self.all[id.0].bindings.entry(name.clone()).or_default();
        let joined = domain.join(&binding.argument, value);
        if !joined.is_same_as(&binding.argument) {
            binding.argument = joined;
            self.changed = true;
        }
    }

    pub(super) fn bind_later(&mut self, id: EnvironmentId, name: &Atom, promise: Arc<Promise>) {
        let binding = self.all[id.0].bindings.entry(name.clone()).or_default();
        if !binding.promises.contains(&promise) {
            binding.promises.push(promise);
            self.changed = true;
        }
    }

    pub(super) fn compute(
        &mut self,
        domain: &DispatchClasses,
        id: EnvironmentId,
        name: &Atom,
        function: &Value,
    ) {
        self.share(id, name);
        let binding = self.all[id.0].bindings.entry(name.clone()).or_default();
        let joined = domain.join(&binding.computed_by, function);
        if !joined.is_same_as(&binding.computed_by) {
            binding.computed_by = joined;
            self.changed = true;
        }
    }

    pub(super) fn remove(&mut self, id: EnvironmentId, name: &Atom) {
        self.share(id, name);
        let environment = &mut self.all[id.0];
        environment.assigned.remove(name);
        if environment.removed.insert(name.clone()) {
            self.changed = true;
        }
    }

    pub(super) fn bind_missing(&mut self, id: EnvironmentId, name: &Atom) {
        let binding = self.all[id.0].bindings.entry(name.clone()).or_default();
        binding.is_argument = true;
        if !binding.may_be_missing {
            binding.may_be_missing = true;
            self.changed = true;
        }
    }

    pub(super) fn add_class(&mut self, id: EnvironmentId, classes: Vec<ClassName>) {
        let environment = &mut self.all[id.0];
        if !environment.classes.contains(&classes) {
            environment.classes.push(classes);
            self.changed = true;
        }
    }

    pub(super) fn hold_attribute(
        &mut self,
        domain: &DispatchClasses,
        id: EnvironmentId,
        value: &Value,
    ) {
        let environment = &mut self.all[id.0];
        let joined = domain.join(&environment.attributes, value);
        if !joined.is_same_as(&environment.attributes) {
            environment.attributes = joined;
            self.changed = true;
        }
    }

    pub(super) fn state(&self, id: EnvironmentId) -> State {
        let environment = self.get(id);
        State {
            current: environment.flow.as_ref().map(|flow| flow.current.clone()),
            assigned: environment.assigned.clone(),
        }
    }

    pub(super) fn restore(&mut self, id: EnvironmentId, state: State) {
        let environment = &mut self.all[id.0];
        environment.assigned = state.assigned;
        if let (Some(flow), Some(mut current)) = (&mut environment.flow, state.current) {
            current.retain(|name, _| !environment.shared.contains(name));
            flow.current = current;
        }
    }

    pub(super) fn forget_current(&mut self, id: EnvironmentId, names: &BTreeSet<Atom>) {
        if let Some(flow) = &mut self.all[id.0].flow {
            flow.current.retain(|name, _| !names.contains(name));
            flow.version += 1;
        }
    }
}

#[derive(Clone)]
pub(super) struct State {
    current: Option<BTreeMap<Atom, Current>>,
    assigned: BTreeSet<Atom>,
}

impl State {
    pub(super) fn merge(self, domain: &DispatchClasses, other: &Self) -> Self {
        let current = match (self.current, &other.current) {
            (Some(left), Some(right)) => Some(
                left.into_iter()
                    .filter_map(|(name, value)| {
                        let merged = match (value, right.get(&name)?) {
                            (Current::Argument, Current::Argument) => Current::Argument,
                            (Current::Value(left), Current::Value(right)) => {
                                Current::Value(domain.join(&left, right))
                            }
                            _ => return None,
                        };
                        Some((name, merged))
                    })
                    .collect(),
            ),
            _ => None,
        };
        Self {
            current,
            assigned: self
                .assigned
                .intersection(&other.assigned)
                .cloned()
                .collect(),
        }
    }
}
