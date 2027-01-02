use super::value::{DispatchClasses, Value};
use crate::package::{Atom, ClassName, EnvironmentLabel, PackageId};
use crate::syntax::Span;
use crate::syntax::code::Code;
use std::cell::RefCell;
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
    CallersOf(FrameId),
}

impl Place {
    pub(super) fn is_unknown(&self) -> bool {
        matches!(self, Self::Outside | Self::CallersOf(_))
    }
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
    Passed(Slot, Value),
    Known(Value),
    AnyNumberOf(Value),
    Empty,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) struct Slot {
    pub(super) frame: FrameId,
    pub(super) position: usize,
    pub(super) marks: Marks,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) enum Missing {
    #[default]
    Never,
    Always,
    Sometimes,
}

impl Missing {
    pub(super) fn or(self, other: Self) -> Self {
        if self == other { self } else { Self::Sometimes }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) struct Marks {
    pub(super) leaves_elsewhere: bool,
    pub(super) names_outside_classes: bool,
    pub(super) missing: Missing,
}

impl Marks {
    pub(super) fn or(self, other: Self) -> Self {
        Self {
            leaves_elsewhere: self.leaves_elsewhere || other.leaves_elsewhere,
            names_outside_classes: self.names_outside_classes || other.names_outside_classes,
            missing: self.missing.or(other.missing),
        }
    }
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
    pub(super) slots: BTreeSet<Slot>,
    pub(super) argument: Value,
    pub(super) value: Value,
    pub(super) computed_by: Value,
    pub(super) is_argument: bool,
    pub(super) may_be_missing: bool,
    given_at: Moment,
    assigned_at: Moment,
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
    sometimes_unassigned: BTreeSet<Atom>,
    pub(super) removed: BTreeSet<Atom>,
    pub(super) dots: Option<Vec<Argument>>,
    pub(super) may_change_dispatch: bool,
    bindings_changed_at: Moment,
    changed_at: Moment,
    opened_at: Moment,
    named_at: Moment,
    runs: u64,
}

pub(super) type Moment = u64;

#[derive(Clone, Copy, Debug)]
struct Seen {
    at: Moment,
    bindings_at: Option<Moment>,
}

#[derive(Clone, Copy, Debug)]
struct SeenVariable {
    at: Moment,
    given_at: Option<Moment>,
    assigned_at: Option<Moment>,
}

fn earliest(one: Option<Moment>, other: Option<Moment>) -> Option<Moment> {
    one.into_iter().chain(other).min()
}

#[derive(Clone, Debug)]
struct SeenCurrent {
    value: Current,
    during_run: u64,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Noted {
    environments: BTreeMap<EnvironmentId, Seen>,
    names: BTreeMap<EnvironmentId, Moment>,
    variables: BTreeMap<(EnvironmentId, Atom), SeenVariable>,
    current: BTreeMap<(EnvironmentId, Atom), SeenCurrent>,
    assigned: BTreeSet<(EnvironmentId, Atom)>,
    pub(super) calls: BTreeMap<FrameId, Moment>,
}

impl Noted {
    fn see(&mut self, environment: EnvironmentId, seen: Seen) {
        let known = self.environments.entry(environment).or_insert(seen);
        known.at = known.at.min(seen.at);
        known.bindings_at = earliest(known.bindings_at, seen.bindings_at);
    }

    fn see_names(&mut self, environment: EnvironmentId, at: Moment) {
        let known = self.names.entry(environment).or_insert(at);
        *known = at.min(*known);
    }

    fn see_variable(&mut self, key: (EnvironmentId, Atom), seen: SeenVariable) {
        let known = self.variables.entry(key).or_insert(seen);
        known.at = known.at.min(seen.at);
        known.given_at = earliest(known.given_at, seen.given_at);
        known.assigned_at = earliest(known.assigned_at, seen.assigned_at);
    }

    pub(super) fn settle_own(&mut self, environment: EnvironmentId) {
        self.current.retain(|(known, _), _| *known != environment);
        self.assigned.retain(|(known, _)| *known != environment);
    }
}

pub(super) struct Variable<'a> {
    pub(super) current: Option<Current>,
    pub(super) binding: Option<&'a Binding>,
    pub(super) openness: Openness,
    pub(super) under_unknown_names: &'a Value,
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
    now: Moment,
    noted: RefCell<Noted>,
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
        let openness = if place.is_unknown() {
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
            sometimes_unassigned: BTreeSet::new(),
            removed: BTreeSet::new(),
            dots: None,
            may_change_dispatch: false,
            bindings_changed_at: 0,
            changed_at: 0,
            opened_at: 0,
            named_at: 0,
            runs: 0,
        });
        self.places.insert(place, id);
        id
    }

    pub(super) fn known_at(&self, place: &Place) -> Option<EnvironmentId> {
        self.places.get(place).copied()
    }

    pub(super) fn place(&self, id: EnvironmentId) -> &Place {
        &self.all[id.0].place
    }

    pub(super) fn promises_running(&self, id: EnvironmentId) -> Option<usize> {
        let flow = self.all[id.0].flow.as_ref()?;
        Some(flow.promises_running)
    }

    pub(super) fn parent(&self, id: EnvironmentId) -> Option<EnvironmentId> {
        self.all[id.0].parent
    }

    pub(super) fn get(&self, id: EnvironmentId) -> &Environment {
        let environment = &self.all[id.0];
        self.see(id, environment.flow.is_none());
        environment
    }

    pub(super) fn get_with_bindings(&self, id: EnvironmentId) -> &Environment {
        self.see(id, true);
        &self.all[id.0]
    }

    fn see(&self, id: EnvironmentId, with_current_bindings: bool) {
        self.noted.borrow_mut().see(
            id,
            Seen {
                at: self.now,
                bindings_at: with_current_bindings.then_some(self.now),
            },
        );
    }

    fn see_variable(&self, id: EnvironmentId, name: &str, as_given: bool, as_assigned: bool) {
        self.noted.borrow_mut().see_variable(
            (id, name.into()),
            SeenVariable {
                at: self.now,
                given_at: as_given.then_some(self.now),
                assigned_at: as_assigned.then_some(self.now),
            },
        );
    }

    pub(super) fn has_name_starting_with(&self, id: EnvironmentId, prefix: &str) -> bool {
        self.noted.borrow_mut().see_names(id, self.now);
        self.all[id.0]
            .bindings
            .keys()
            .any(|name| name.starts_with(prefix))
    }

    pub(super) fn may_hold_a_method(&self, id: EnvironmentId) -> bool {
        self.noted.borrow_mut().see_names(id, self.now);
        self.see_variable(id, "", false, false);
        let environment = &self.all[id.0];
        environment.openness == Openness::MayHoldAnything
            || !environment.under_unknown_names.is_impossible()
            || environment
                .bindings
                .keys()
                .any(|name| name.trim_start_matches('.').contains('.'))
    }

    pub(super) fn variable(&self, id: EnvironmentId, name: &str) -> Variable<'_> {
        let environment = &self.all[id.0];
        let current = environment.flow.as_ref().and_then(|flow| {
            let (name, value) = flow.current.get_key_value(name)?;
            self.noted
                .borrow_mut()
                .current
                .entry((id, name.clone()))
                .or_insert_with(|| SeenCurrent {
                    value: value.clone(),
                    during_run: environment.runs,
                });
            Some(value.clone())
        });
        let is_strong = matches!(current, Some(Current::Value(_)));
        self.see_variable(id, name, !is_strong, current.is_none());
        Variable {
            current,
            binding: environment.bindings.get(name),
            openness: environment.openness,
            under_unknown_names: &environment.under_unknown_names,
        }
    }

    pub(super) fn computed_by(&self, id: EnvironmentId, name: &str) -> Option<&Value> {
        self.see_variable(id, name, true, false);
        self.all[id.0]
            .bindings
            .get(name)
            .map(|binding| &binding.computed_by)
            .filter(|function| !function.is_impossible())
    }

    pub(super) fn is_removed(&self, id: EnvironmentId, name: &str) -> bool {
        self.see_variable(id, name, false, false);
        self.all[id.0].removed.contains(name)
    }

    pub(super) fn is_argument(&self, id: EnvironmentId, name: &str) -> bool {
        self.see_variable(id, name, true, false);
        self.all[id.0]
            .bindings
            .get(name)
            .is_some_and(|binding| binding.is_argument)
    }

    pub(super) fn is_assigned(&self, id: EnvironmentId, name: &str) -> bool {
        let environment = &self.all[id.0];
        let Some(name) = environment
            .assigned
            .get(name)
            .filter(|name| !environment.sometimes_unassigned.contains(*name))
        else {
            return false;
        };
        self.noted.borrow_mut().assigned.insert((id, name.clone()));
        true
    }

    pub(super) fn now(&self) -> Moment {
        self.now
    }

    pub(super) fn advance(&mut self) -> Moment {
        self.now += 1;
        self.now
    }

    pub(super) fn change(&mut self, id: EnvironmentId) {
        let now = self.advance();
        let environment = &mut self.all[id.0];
        environment.bindings_changed_at = now;
        environment.changed_at = now;
    }

    fn change_bindings(&mut self, id: EnvironmentId, name: &Atom) {
        let now = self.advance();
        let environment = &mut self.all[id.0];
        environment.bindings_changed_at = now;
        if environment.flow.is_none() || environment.shared.contains(name) {
            environment.changed_at = now;
        }
        if let Some(binding) = environment.bindings.get_mut(name) {
            binding.assigned_at = now;
        }
    }

    fn change_given(&mut self, id: EnvironmentId, name: &Atom) {
        self.change(id);
        let now = self.now;
        if let Some(binding) = self.all[id.0].bindings.get_mut(name) {
            binding.given_at = now;
        }
    }

    fn change_openness(&mut self, id: EnvironmentId) {
        self.change(id);
        self.all[id.0].opened_at = self.now;
    }

    fn binding(&mut self, id: EnvironmentId, name: &Atom) -> &mut Binding {
        if !self.all[id.0].bindings.contains_key(name) {
            let now = self.advance();
            self.all[id.0].named_at = now;
            self.all[id.0].bindings_changed_at = now;
            self.all[id.0].bindings.insert(
                name.clone(),
                Binding {
                    given_at: now,
                    assigned_at: now,
                    ..Binding::default()
                },
            );
        }
        self.all[id.0].bindings.entry(name.clone()).or_default()
    }

    pub(super) fn begin_noting(&mut self) -> Noted {
        std::mem::take(self.noted.get_mut())
    }

    pub(super) fn end_noting(&mut self, outer: Noted) -> Noted {
        std::mem::replace(self.noted.get_mut(), outer)
    }

    pub(super) fn note_call(&mut self, frame: FrameId, changed_at: Moment) {
        let calls = &mut self.noted.get_mut().calls;
        let known = calls.entry(frame).or_insert(changed_at);
        *known = changed_at.min(*known);
    }

    pub(super) fn note_all(&mut self, noted: &Noted) {
        let into = self.noted.get_mut();
        for (environment, seen) in &noted.environments {
            into.see(*environment, *seen);
        }
        for (frame, changed_at) in &noted.calls {
            let known = into.calls.entry(*frame).or_insert(*changed_at);
            *known = (*known).min(*changed_at);
        }
        for (environment, at) in &noted.names {
            into.see_names(*environment, *at);
        }
        for (key, seen) in &noted.variables {
            into.see_variable(key.clone(), *seen);
        }
        for (key, seen) in &noted.current {
            into.current
                .entry(key.clone())
                .or_insert_with(|| seen.clone());
        }
        into.assigned.extend(noted.assigned.iter().cloned());
    }

    fn current_still(&self, id: EnvironmentId, name: &Atom, seen: &SeenCurrent) -> bool {
        self.all[id.0].flow.as_ref().is_some_and(|flow| {
            flow.current
                .get(name)
                .is_some_and(|value| match (value, &seen.value) {
                    (Current::Argument, Current::Argument) => true,
                    (Current::Value(now), Current::Value(then)) => now.is_same_as(then),
                    _ => false,
                })
        })
    }

    pub(super) fn note_current_values_of(&mut self, noted: &Noted) {
        for ((id, name), seen) in &noted.current {
            if self.current_still(*id, name, seen) {
                self.noted
                    .get_mut()
                    .current
                    .entry((*id, name.clone()))
                    .or_insert_with(|| seen.clone());
            } else if self.all[id.0].flow.is_some() {
                self.share(*id, name);
            }
        }
        for (id, name) in &noted.assigned {
            if self.all[id.0].assigned.contains(name) {
                self.noted.get_mut().assigned.insert((*id, name.clone()));
            }
        }
    }

    pub(super) fn dbg_why(&self, noted: &Noted) -> String {
        noted
            .environments
            .iter()
            .filter_map(|(id, seen)| {
                let e = &self.all[id.0];
                let at = if seen
                    .bindings_at
                    .is_some_and(|at| e.bindings_changed_at > at)
                {
                    Moment::MAX
                } else {
                    e.changed_at
                };
                (at > seen.at).then(|| {
                    format!(
                        "{:?} at {at} seen {} names {:?}",
                        e.place,
                        seen.at,
                        e.bindings.keys().take(6).collect::<Vec<_>>()
                    )
                })
            })
            .chain(
                noted
                    .names
                    .iter()
                    .filter(|(id, at)| self.all[id.0].named_at > **at)
                    .map(|(id, _)| format!("names of {:?}", self.all[id.0].place)),
            )
            .chain(
                noted
                    .variables
                    .iter()
                    .filter(|((id, n), seen)| {
                        let e = &self.all[id.0];
                        e.opened_at > seen.at
                            || e.bindings.get(n).is_some_and(|b| {
                                seen.given_at.is_some_and(|at| b.given_at > at)
                                    || seen.assigned_at.is_some_and(|at| b.assigned_at > at)
                            })
                    })
                    .map(|((id, n), _)| format!("variable {n} of {:?}", self.all[id.0].place)),
            )
            .chain(
                noted
                    .current
                    .iter()
                    .filter(|((id, n), seen)| !self.current_still(*id, n, seen))
                    .map(|((id, n), _)| {
                        format!(
                            "current {n} of {:?} {}",
                            self.all[id.0].place,
                            self.all[id.0].flow.is_some()
                        )
                    }),
            )
            .chain(
                noted
                    .assigned
                    .iter()
                    .filter(|(id, n)| {
                        self.all[id.0].flow.is_some() && !self.all[id.0].assigned.contains(n)
                    })
                    .map(|(id, n)| format!("assigned {:?} {n}", self.all[id.0].place)),
            )
            .collect::<Vec<_>>()
            .join(" ; ")
    }

    pub(super) fn are_unchanged(&mut self, noted: &Noted) -> bool {
        let mut are_unchanged = noted.environments.iter().all(|(id, seen)| {
            let environment = &self.all[id.0];
            environment.changed_at <= seen.at
                && seen
                    .bindings_at
                    .is_none_or(|at| environment.bindings_changed_at <= at)
        }) && noted
            .names
            .iter()
            .all(|(id, at)| self.all[id.0].named_at <= *at)
            && noted.variables.iter().all(|((id, name), seen)| {
                let environment = &self.all[id.0];
                environment.opened_at <= seen.at
                    && environment.bindings.get(name).is_none_or(|binding| {
                        seen.given_at.is_none_or(|at| binding.given_at <= at)
                            && seen.assigned_at.is_none_or(|at| binding.assigned_at <= at)
                    })
            });
        for ((id, name), seen) in &noted.current {
            if !self.current_still(*id, name, seen) {
                are_unchanged = false;
                let environment = &self.all[id.0];
                if environment.flow.is_some() && environment.runs == seen.during_run {
                    self.share(*id, name);
                }
            }
        }
        for (id, name) in &noted.assigned {
            let environment = &mut self.all[id.0];
            if !environment.assigned.contains(name) {
                are_unchanged = false;
                environment.sometimes_unassigned.insert(name.clone());
            }
        }
        are_unchanged
    }

    pub(super) fn start_run(&mut self, id: EnvironmentId, flow: Flow) {
        let environment = &mut self.all[id.0];
        environment.runs += 1;
        environment.assigned.clear();
        environment.flow = Some(flow);
    }

    pub(super) fn end_run(&mut self, id: EnvironmentId, assigned: BTreeSet<Atom>, changed: bool) {
        let environment = &mut self.all[id.0];
        environment.flow = None;
        environment.assigned = assigned;
        if changed {
            self.change(id);
        }
    }

    pub(super) fn get_mut(&mut self, id: EnvironmentId) -> &mut Environment {
        &mut self.all[id.0]
    }

    pub(super) fn ancestors(&self, id: EnvironmentId) -> impl Iterator<Item = EnvironmentId> + '_ {
        std::iter::successors(Some(id), |id| self.all[id.0].parent)
    }

    pub(super) fn open(&mut self, id: EnvironmentId, openness: Openness) {
        let environment = &mut self.all[id.0];
        if environment.openness < openness {
            environment.openness = openness;
            self.change_openness(id);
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
        self.change_given(id, name);
        self.change_bindings(id, name);
    }

    pub(super) fn share_all(&mut self, id: EnvironmentId) {
        let names = self.all[id.0].bindings.keys().cloned().collect::<Vec<_>>();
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
        if !std::mem::replace(&mut environment.may_change_dispatch, true) {
            self.change(id);
        }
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
            self.change_openness(id);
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
        let binding = self.binding(id, name);
        let joined = domain.join(&binding.value, value);
        if !joined.is_same_as(&binding.value) {
            binding.value = joined;
            self.change_bindings(id, name);
        }
    }

    pub(super) fn bind_argument(
        &mut self,
        domain: &DispatchClasses,
        id: EnvironmentId,
        name: &Atom,
        content: &Content,
    ) {
        self.binding(id, name).is_argument = true;
        match content {
            Content::Waiting(promise) => {
                let binding = self.binding(id, name);
                if !binding.promises.contains(promise) {
                    binding.promises.push(Arc::clone(promise));
                    self.change_given(id, name);
                }
            }
            Content::Passed(slot, value) => {
                self.widen_argument(domain, id, name, value);
                let binding = self.binding(id, name);
                if binding.slots.insert(*slot) {
                    self.change_given(id, name);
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
        let binding = self.binding(id, name);
        let joined = domain.join(&binding.argument, value);
        if !joined.is_same_as(&binding.argument) {
            binding.argument = joined;
            self.change_given(id, name);
        }
    }

    pub(super) fn bind_later(&mut self, id: EnvironmentId, name: &Atom, promise: Arc<Promise>) {
        let binding = self.binding(id, name);
        if !binding.promises.contains(&promise) {
            binding.promises.push(promise);
            self.change_given(id, name);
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
        let binding = self.binding(id, name);
        let joined = domain.join(&binding.computed_by, function);
        if !joined.is_same_as(&binding.computed_by) {
            binding.computed_by = joined;
            self.change_given(id, name);
        }
    }

    pub(super) fn remove(&mut self, id: EnvironmentId, name: &Atom) {
        self.share(id, name);
        let environment = &mut self.all[id.0];
        environment.assigned.remove(name);
        if environment.removed.insert(name.clone()) {
            self.change_openness(id);
        }
    }

    pub(super) fn bind_missing(&mut self, id: EnvironmentId, name: &Atom) {
        let binding = self.binding(id, name);
        binding.is_argument = true;
        if !binding.may_be_missing {
            binding.may_be_missing = true;
            self.change_given(id, name);
        }
    }

    pub(super) fn add_class(&mut self, id: EnvironmentId, classes: Vec<ClassName>) {
        let environment = &mut self.all[id.0];
        if !environment.classes.contains(&classes) {
            environment.classes.push(classes);
            self.change(id);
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
            self.change(id);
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

    pub(super) fn flow_version(&self, id: EnvironmentId) -> Option<u64> {
        self.all[id.0].flow.as_ref().map(|flow| flow.version)
    }

    pub(super) fn forget_flow(&mut self, id: EnvironmentId) {
        let environment = &mut self.all[id.0];
        environment.assigned.clear();
        if let Some(flow) = &mut environment.flow {
            flow.current.clear();
            flow.version += 1;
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
