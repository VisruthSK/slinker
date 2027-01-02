use super::dispatch::{OnUnknownObject, Remaining};
use super::environment::{
    Argument, Content, Current, EnvironmentId, Flow, FrameId, Marks, Missing, Moment, Noted,
    Openness, Place, Promise, Slot,
};
use super::log::{Entry, Given, Summary};
use super::value::{Closure, Contents, Owner, Part, Value};
use super::{Cover, Finding, Stop, Traced, Tracer};
use crate::package::{Atom, BindingName, PackageId, PackageProvider};
use crate::syntax::Span;
use crate::syntax::code::{Code, CodeArgument, CodeCall, CodeParameter, FunctionCode};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

const SEPARATE_RECURSIONS: usize = 2;
const DISTINCT_INPUTS: usize = 64;
const JOINS_IN_DETAIL: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Site {
    pub(super) span: Option<Span>,
    pub(super) detail: Atom,
}

impl Site {
    pub(super) fn hook(package: PackageId) -> Self {
        Self {
            span: None,
            detail: format!("{package:?}").into(),
        }
    }

    pub(super) fn of(call: &CodeCall) -> Self {
        Self {
            span: Some(call.span.clone()),
            detail: "".into(),
        }
    }

    pub(super) fn within(&self, detail: &str) -> Self {
        Self {
            span: self.span.clone(),
            detail: format!("{}/{detail}", self.detail).into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Callee {
    Installed(Owner, BindingName),
    Closure(Arc<FunctionCode>, EnvironmentId),
    OnUnknown(OnUnknownObject),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Fact {
    Value(Value, Marks),
    AnyNumberOf(Value),
    Code(Arc<Promise>),
    Empty,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Inputs {
    Exactly(Vec<(Option<Atom>, Fact)>),
    Any,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct FrameKey {
    callee: Callee,
    inputs: Inputs,
    dispatched: Option<Dispatched>,
    cover: Cover,
    is_certain: bool,
    is_watched: bool,
    caller: Option<EnvironmentId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Dispatched {
    pub(super) generic: Atom,
    pub(super) owner: Owner,
    pub(super) object: Value,
    pub(super) remaining: Remaining,
}

pub(super) struct Frame {
    pub(super) callee: Callee,
    pub(super) owner: Owner,
    pub(super) label: Atom,
    pub(super) environment: EnvironmentId,
    callers: Vec<EnvironmentId>,
    shows_callers: bool,
    is_watched: bool,
    scopes: BTreeSet<EnvironmentId>,
    looks_for_methods: bool,
    above: Option<FrameId>,
    site: Site,
    arguments: Option<Vec<Argument>>,
    pub(super) omitted: BTreeSet<Atom>,
    pub(super) given: Vec<Summary>,
    pub(super) given_names: BTreeSet<Atom>,
    pub(super) returned: Value,
    assigned_at_exits: Option<BTreeSet<Atom>>,
    assigned_before: BTreeSet<Atom>,
    pub(super) on_exit: Vec<Code>,
    pub(super) dispatched: Option<Dispatched>,
    pub(super) first_parameter: Option<Atom>,
    is_active: bool,
    was_reentered: bool,
    is_unclean: bool,
    times_joined: usize,
    marks: Marks,
    pub(super) cover: Cover,
    pub(super) log: Vec<Entry>,
    pub(super) summary: Summary,
    noted: Noted,
    started_at: Moment,
    changed_at: Moment,
    checked_in: usize,
    outdated_in: usize,
    pub(super) dbg_runs: usize,
}

#[derive(Clone, Copy)]
enum Running<'a> {
    Function(&'a Arc<FunctionCode>),
    OnUnknown(&'a OnUnknownObject, &'a Site),
}

impl<'a> Running<'a> {
    fn parameters(self) -> &'a [CodeParameter] {
        match self {
            Self::Function(code) => &code.parameters,
            Self::OnUnknown(..) => &[],
        }
    }
}

pub(super) struct Matched {
    pub(super) given: BTreeMap<Atom, Argument>,
    pub(super) dots: Vec<Argument>,
    pub(super) spread: Option<Value>,
}

impl Matched {
    pub(super) fn new<'a>(
        formals: impl IntoIterator<Item = &'a str>,
        arguments: &[Argument],
        joined: impl Fn(Vec<Value>) -> Value,
    ) -> Self {
        let formals = formals.into_iter().collect::<Vec<_>>();
        let before_dots = formals
            .iter()
            .position(|formal| *formal == "...")
            .unwrap_or(formals.len());
        let mut given = BTreeMap::new();
        let mut used = vec![false; arguments.len()];
        let mut spread = Vec::new();
        for (argument, used) in arguments.iter().zip(&mut used) {
            if let Content::AnyNumberOf(value) = &argument.content {
                spread.push(value.clone());
                *used = true;
            } else if let Some(name) = &argument.name
                && name != "..."
                && formals.contains(&name.as_str())
                && !given.contains_key(name)
            {
                given.insert(name.clone(), argument.clone());
                *used = true;
            }
        }
        for (argument, used) in arguments.iter().zip(&mut used) {
            let Some(name) = argument.name.as_ref().filter(|name| !name.is_empty()) else {
                continue;
            };
            if *used {
                continue;
            }
            let mut partial = formals[..before_dots].iter().filter(|formal| {
                formal.starts_with(name.as_str()) && !given.contains_key(**formal)
            });
            if let (Some(formal), None) = (partial.next(), partial.next()) {
                given.insert(Atom::from(*formal), argument.clone());
                *used = true;
            }
        }
        for formal in &formals[..before_dots] {
            if given.contains_key(*formal) {
                continue;
            }
            let next = arguments.iter().zip(&mut used).find(|(argument, used)| {
                !**used && argument.name.as_ref().is_none_or(|name| name.is_empty())
            });
            let Some((argument, used)) = next else { break };
            given.insert(Atom::from(*formal), argument.clone());
            *used = true;
        }
        Self {
            given,
            dots: arguments
                .iter()
                .zip(&used)
                .filter(|(_, used)| !**used)
                .map(|(argument, _)| argument.clone())
                .collect(),
            spread: (!spread.is_empty()).then(|| joined(spread)),
        }
    }
}

impl<P: PackageProvider> Tracer<'_, P> {
    pub(super) fn matched(&self, formals: &[&str], arguments: &[Argument]) -> Matched {
        Matched::new(formals.iter().copied(), arguments, |values| {
            self.domain.join_all(values)
        })
    }

    pub(super) fn argument_value(&mut self, argument: &Argument) -> Traced<Value> {
        match &argument.content {
            Content::Waiting(promise) => self.force(promise),
            Content::Passed(slot, value) => {
                self.use_slot(*slot);
                Ok(value.clone())
            }
            Content::Known(value) | Content::AnyNumberOf(value) => Ok(value.clone()),
            Content::Empty => Ok(Value::impossible()),
        }
    }

    pub(super) fn given_value(&mut self, matched: &Matched, formal: &str) -> Traced<Option<Value>> {
        match matched.given.get(formal) {
            Some(argument) => self.argument_value(&argument.clone()).map(Some),
            None => Ok(matched.spread.clone()),
        }
    }

    pub(super) fn argument_values(&mut self, arguments: &[Argument]) -> Traced<Vec<Value>> {
        arguments
            .iter()
            .filter(|argument| argument.content != Content::Empty)
            .map(|argument| self.argument_value(argument))
            .collect()
    }

    pub(super) fn arguments_of(
        &mut self,
        arguments: &[CodeArgument],
        environment: EnvironmentId,
    ) -> Vec<Argument> {
        let mut made = Vec::new();
        for argument in arguments {
            match &argument.value {
                Some(Code::Name(name)) if name == "..." => {
                    made.extend(self.dots(environment));
                }
                Some(code) => made.push(Argument {
                    name: argument.name.clone(),
                    content: Content::Waiting(Arc::new(Promise {
                        code: code.clone(),
                        environment,
                        frame: self.frame,
                    })),
                }),
                None => made.push(Argument {
                    name: argument.name.clone(),
                    content: Content::Empty,
                }),
            }
        }
        made
    }

    pub(super) fn dots(&self, environment: EnvironmentId) -> Vec<Argument> {
        self.environments
            .ancestors(environment)
            .find_map(|environment| self.environments.get(environment).dots.clone())
            .unwrap_or_default()
    }

    pub(super) fn frame_of(&self, environment: EnvironmentId) -> Option<FrameId> {
        self.environments
            .ancestors(environment)
            .find_map(|environment| match *self.environments.place(environment) {
                Place::Frame(frame) => Some(frame),
                _ => None,
            })
    }

    pub(super) fn call_value(
        &mut self,
        function: &Value,
        arguments: &[Argument],
        caller: EnvironmentId,
        site: &Site,
    ) -> Traced<Value> {
        let running = std::mem::replace(&mut self.site_running, site.span.clone());
        let outcome = self.call_parts(function, arguments, caller, site);
        self.site_running = running;
        outcome
    }

    fn call_parts(
        &mut self,
        function: &Value,
        arguments: &[Argument],
        caller: EnvironmentId,
        site: &Site,
    ) -> Traced<Value> {
        let dispatched = self.dispatching.take();
        let mut result = Value::impossible();
        let ways = function.parts().len() + usize::from(function.may_be_anything());
        self.alternatives += usize::from(ways > 1);
        if function.may_be_anything() {
            let called = self.unknown_call(arguments, site)?;
            result = self.domain.join(&result, &called);
        }
        for part in function.parts() {
            let value = match part {
                Part::Installed(owner, name) => {
                    self.call_installed(*owner, name, arguments, caller, site, dispatched.clone())?
                }
                Part::Function(closure) => self.call_closure(
                    &Callee::Closure(Arc::clone(&closure.code), closure.environment),
                    self.owner_of(closure.environment),
                    closure,
                    arguments,
                    caller,
                    site,
                    dispatched.clone(),
                )?,
                Part::Inert(_) | Part::Object(_) if !function.may_be_anything() => {
                    self.unknown_call(arguments, site)?
                }
                Part::Unfollowed => {
                    self.leave_unreported(Finding::UnknownFunction(
                        "a result slinker could not follow".into(),
                    ));
                    Value::unfollowed()
                }
                _ => continue,
            };
            result = self.domain.join(&result, &value);
        }
        self.alternatives -= usize::from(ways > 1);
        Ok(result)
    }

    pub(super) fn owner_of(&self, environment: EnvironmentId) -> Owner {
        self.environments
            .ancestors(environment)
            .find_map(|environment| match self.environments.place(environment) {
                Place::Namespace(package) | Place::Private(package, _) => {
                    Some(Owner::Package(*package))
                }
                _ => None,
            })
            .unwrap_or(Owner::Base)
    }

    pub(super) fn text_of_call(&self, span: &Span) -> Atom {
        const SHOWN: usize = 60;
        let text = self.sources.text(span).unwrap_or_default();
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let end = text
            .char_indices()
            .nth(SHOWN)
            .map_or(text.len(), |(end, _)| end);
        text[..end].into()
    }

    pub(super) fn unknown_call(&mut self, arguments: &[Argument], site: &Site) -> Traced<Value> {
        let called = site.span.as_ref().map(|span| self.text_of_call(span));
        self.report(Finding::UnknownFunction(
            called.unwrap_or_else(|| "".into()),
        ));
        if !self.follows_unknown_calls() {
            return Ok(Value::unfollowed());
        }
        for value in self.argument_values(arguments)? {
            self.expose(&value)?;
        }
        Ok(Value::unknown())
    }

    pub(super) fn expose(&mut self, value: &Value) -> Traced<()> {
        self.where_errors_may_be_caught(|tracer| tracer.expose_to_any_caller(value))
    }

    fn expose_to_any_caller(&mut self, value: &Value) -> Traced<()> {
        for part in value.parts() {
            match part {
                Part::Function(_) | Part::Installed(..) => {
                    let global = self.global();
                    let site = Site {
                        span: self.site_running.clone(),
                        detail: "unknown caller".into(),
                    };
                    self.call_value(
                        &part.clone().into(),
                        &[Argument::any_number_of(Value::unknown())],
                        global,
                        &site,
                    )?;
                }
                Part::Environment(start) => {
                    let reachable = self
                        .environments
                        .ancestors(*start)
                        .collect::<Vec<_>>()
                        .into_iter()
                        .enumerate()
                        .take_while(|(distance, environment)| {
                            *distance == 0
                                || matches!(
                                    *self.environments.place(*environment),
                                    Place::Frame(_) | Place::Created(..) | Place::Private(..)
                                )
                        })
                        .map(|(_, environment)| environment)
                        .collect::<Vec<_>>();
                    for environment in reachable {
                        if self.environments.get(environment).openness == Openness::MayHoldAnything
                        {
                            continue;
                        }
                        self.environments
                            .open(environment, Openness::MayHoldAnything);
                        let environment = self.environments.get_with_bindings(environment);
                        let held = environment
                            .bindings
                            .values()
                            .flat_map(|binding| [&binding.value, &binding.computed_by])
                            .cloned()
                            .chain([environment.under_unknown_names.clone()])
                            .collect::<Vec<_>>();
                        for value in held {
                            self.expose(&value)?;
                        }
                    }
                }
                Part::Object(object) => {
                    for value in object
                        .contents
                        .values()
                        .into_iter()
                        .chain([&object.attributes])
                    {
                        self.expose(value)?;
                    }
                }
                Part::Constant(_)
                | Part::Code(_)
                | Part::AnyCode
                | Part::Plain
                | Part::RoutineAddress(_)
                | Part::Inert(_)
                | Part::Unfollowed => {}
            }
        }
        Ok(())
    }

    pub(super) fn callers_of(&mut self, id: FrameId) -> Vec<EnvironmentId> {
        let mut seen = BTreeSet::from([id]);
        let mut unvisited = vec![id];
        let mut callers = BTreeSet::new();
        while let Some(id) = unvisited.pop() {
            let frame = &mut self.frames[id.0];
            frame.shows_callers = true;
            self.told_apart_by_caller.insert(frame.callee.clone());
            let _ = self.environments.get(frame.environment);
            for caller in &frame.callers {
                match *self.environments.place(*caller) {
                    Place::CallersOf(generic) => {
                        if seen.insert(generic) {
                            unvisited.push(generic);
                        }
                    }
                    _ => {
                        callers.insert(*caller);
                    }
                }
            }
        }
        callers.into_iter().collect()
    }

    pub(super) fn whoever_called(&mut self, id: FrameId) -> EnvironmentId {
        self.environments.at(Place::CallersOf(id), None)
    }

    pub(super) fn scopes_of_methods(&mut self, id: FrameId) -> Vec<EnvironmentId> {
        let frame = &mut self.frames[id.0];
        frame.looks_for_methods = true;
        let _ = self.environments.get(frame.environment);
        frame.scopes.iter().copied().collect()
    }

    fn scopes_seen_from(&self, caller: EnvironmentId) -> BTreeSet<EnvironmentId> {
        if let Place::CallersOf(generic) = *self.environments.place(caller) {
            return self.frames[generic.0].scopes.clone();
        }
        self.environments
            .ancestors(caller)
            .find(|environment| {
                !matches!(
                    self.environments.place(*environment),
                    Place::Frame(_) | Place::Created(..)
                ) || self.environments.may_hold_a_method(*environment)
            })
            .into_iter()
            .collect()
    }

    pub(super) fn passed_to(&self, id: FrameId) -> &[Argument] {
        let frame = &self.frames[id.0];
        let _ = self.environments.get(frame.environment);
        frame.arguments.as_deref().unwrap_or_default()
    }

    fn active_calls(&self, callee: &Callee, site: &Site, generic: Option<&Atom>) -> Vec<FrameId> {
        let is_base = matches!(callee, Callee::Installed(Owner::Base, _));
        let is_watched = self.may_survive_a_failure();
        self.stack
            .iter()
            .rev()
            .copied()
            .filter(|frame| {
                let frame = &self.frames[frame.0];
                frame.callee == *callee
                    && frame.is_watched == is_watched
                    && (!is_base || frame.site == *site)
                    && frame
                        .dispatched
                        .as_ref()
                        .map(|dispatched| &dispatched.generic)
                        == generic
            })
            .collect()
    }

    fn inspects_arguments(&mut self, function: &FunctionCode) -> bool {
        if let Some(known) = self.inspects_arguments.get(&function.span) {
            return *known;
        }
        let mut names = BTreeSet::new();
        all_names(&function.body, &mut names);
        for parameter in &function.parameters {
            if let Some(default) = &parameter.default {
                all_names(default, &mut names);
            }
        }
        let inspects = names.contains("substitute");
        self.inspects_arguments
            .insert(function.span.clone(), inspects);
        inspects
    }

    #[expect(clippy::too_many_arguments)]
    pub(super) fn call_closure(
        &mut self,
        callee: &Callee,
        owner: Owner,
        closure: &Closure,
        arguments: &[Argument],
        caller: EnvironmentId,
        site: &Site,
        dispatched: Option<Dispatched>,
    ) -> Traced<Value> {
        let inspects_arguments = self.inspects_arguments(&closure.code);
        let mut facts = Vec::new();
        let mut given = Vec::new();
        for argument in arguments {
            let (fact, source) = match &argument.content {
                Content::Waiting(promise)
                    if !inspects_arguments && may_run_early(&promise.code) =>
                {
                    self.alternatives += 1;
                    let id = self.evaluated(promise)?;
                    self.alternatives -= 1;
                    let evaluated = &self.evaluations[id.0];
                    (
                        Fact::Value(evaluated.value.clone(), evaluated.marks),
                        Some(Given::Evaluated(id)),
                    )
                }
                Content::Waiting(promise) => (Fact::Code(Arc::clone(promise)), None),
                Content::Passed(slot, value) => (
                    Fact::Value(value.clone(), slot.marks),
                    Some(Given::PassedOn(*slot)),
                ),
                Content::Known(value) => (Fact::Value(value.clone(), Marks::default()), None),
                Content::AnyNumberOf(value) => (Fact::AnyNumberOf(value.clone()), None),
                Content::Empty => (Fact::Empty, None),
            };
            facts.push((argument.name.clone(), fact));
            given.push(source);
        }
        let cover = self.cover_of(callee);
        let mut key = FrameKey {
            callee: callee.clone(),
            inputs: Inputs::Exactly(facts.clone()),
            dispatched: dispatched.clone(),
            cover,
            is_certain: cover != Cover::None && (self.alternatives == 0 || cover != self.cover),
            is_watched: self.may_survive_a_failure(),
            caller: self.told_apart_by_caller.contains(callee).then_some(caller),
        };
        let id = match self.frame_at.get(&key) {
            Some(known) => *known,
            None => {
                let generic = dispatched.as_ref().map(|dispatched| &dispatched.generic);
                let active = self.active_calls(callee, site, generic);
                let variants = self.variants.get(callee).copied().unwrap_or_default();
                if active.len() >= SEPARATE_RECURSIONS {
                    active[0]
                } else {
                    if variants >= DISTINCT_INPUTS {
                        key.inputs = Inputs::Any;
                        key.dispatched = dispatched.as_ref().map(|dispatched| Dispatched {
                            object: Value::impossible(),
                            remaining: Remaining::Any,
                            ..dispatched.clone()
                        });
                        key.caller = None;
                    }
                    match self.frame_at.get(&key) {
                        Some(known) => *known,
                        None => self.new_frame(
                            key.clone(),
                            owner,
                            closure.label.clone(),
                            closure.environment,
                            Some(&closure.code),
                            site,
                        ),
                    }
                }
            }
        };
        self.stop_if_known_unclean(id)?;
        let passed = facts
            .into_iter()
            .zip(&given)
            .enumerate()
            .map(|(position, ((name, fact), given))| Argument {
                name,
                content: match (fact, given) {
                    (Fact::Value(value, marks), Some(_)) => Content::Passed(
                        Slot {
                            frame: id,
                            position,
                            marks,
                        },
                        value,
                    ),
                    (Fact::Value(value, _), None) => Content::Known(value),
                    (Fact::AnyNumberOf(value), _) => Content::AnyNumberOf(value),
                    (Fact::Code(promise), _) => Content::Waiting(promise),
                    (Fact::Empty, _) => Content::Empty,
                },
            })
            .collect::<Vec<_>>();
        self.receive(id, &closure.code.parameters, passed, &given);
        if let Some(dispatched) = dispatched {
            self.record_dispatch(id, dispatched);
        }
        if !self.frames[id.0].callers.contains(&caller) {
            self.frames[id.0].callers.push(caller);
            if self.frames[id.0].shows_callers && self.frames[id.0].callers.len() > 1 {
                self.environments.change(self.frames[id.0].environment);
            }
        }
        let scopes = self.scopes_seen_from(caller);
        if !scopes.is_subset(&self.frames[id.0].scopes) {
            self.frames[id.0].scopes.extend(scopes);
            if self.frames[id.0].looks_for_methods {
                self.environments.change(self.frames[id.0].environment);
            }
        }
        if self.may_reuse(id) {
            self.count_marks(self.frames[id.0].marks);
            self.frames[id.0].was_reentered |= self.frames[id.0].is_active;
        } else {
            self.frames[id.0].above = self.frame;
            self.frames[id.0].site = site.clone();
            loop {
                self.run_frame(id, Running::Function(&closure.code), cover)?;
                if self.frames[id.0].dbg_runs > 60
                    && self.frames[id.0].dbg_runs % 97 < 3
                    && !self.has_settled(id)
                    && let Some(path) = std::env::var_os("SLINKER_DBG")
                {
                    let f = &self.frames[id.0];
                    let b = self
                        .environments
                        .get(f.environment)
                        .bindings
                        .iter()
                        .map(|(n, b)| {
                            let t = format!("{:?}", b.value);
                            format!(
                                "{n}[{}]={}",
                                t.len(),
                                t.chars().take(700).collect::<String>()
                            )
                        })
                        .collect::<Vec<_>>();
                    let text = format!(
                        "LOOP {} {:?} runs {} env {} own {:?}/{} returned {} B {:?}",
                        f.label,
                        id,
                        f.dbg_runs,
                        self.environments.dbg_why(&f.noted),
                        f.noted.calls.get(&id),
                        f.changed_at,
                        format!("{:?}", f.returned)
                            .chars()
                            .take(500)
                            .collect::<String>(),
                        b
                    );
                    use std::io::Write as _;
                    let mut out = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(path)
                        .unwrap();
                    writeln!(out, "{text}").unwrap();
                }
                if self.has_settled(id) {
                    break;
                }
            }
            if self.told_apart_by_caller.contains(callee) && key.inputs != Inputs::Any {
                key.caller = Some(caller);
                self.frame_at.entry(key).or_insert(id);
            }
        }
        let sources = given.len();
        let value = self.finished(id, site, given);
        if matches!(
            self.frames[id.0].arguments.as_deref(),
            Some([Argument {
                content: Content::AnyNumberOf(_),
                ..
            }])
        ) {
            for position in 0..sources {
                self.log_use(id, position);
            }
        }
        Ok(value)
    }

    fn new_frame(
        &mut self,
        key: FrameKey,
        owner: Owner,
        label: Atom,
        parent: EnvironmentId,
        code: Option<&FunctionCode>,
        site: &Site,
    ) -> FrameId {
        let id = FrameId(self.frames.len());
        let is_watched = key.is_watched;
        let environment = self.environments.at(Place::Frame(id), Some(parent));
        let parameters = code.map_or(&[][..], |code| &code.parameters);
        let mut shared = BTreeSet::new();
        for kept in code.map(|code| &code.body).into_iter().chain(
            parameters
                .iter()
                .filter_map(|parameter| parameter.default.as_ref()),
        ) {
            names_kept_by_inner_code(kept, &mut shared);
        }
        self.environments.get_mut(environment).shared = shared;
        self.frames.push(Frame {
            callee: key.callee.clone(),
            owner,
            label,
            environment,
            callers: Vec::new(),
            shows_callers: false,
            is_watched,
            scopes: BTreeSet::new(),
            looks_for_methods: false,
            above: self.frame,
            site: site.clone(),
            arguments: None,
            omitted: BTreeSet::new(),
            given: Vec::new(),
            given_names: BTreeSet::new(),
            returned: Value::impossible(),
            assigned_at_exits: None,
            assigned_before: BTreeSet::new(),
            on_exit: Vec::new(),
            dispatched: None,
            first_parameter: parameters.first().map(|parameter| parameter.name.clone()),
            is_active: false,
            was_reentered: false,
            is_unclean: false,
            times_joined: 0,
            marks: Marks::default(),
            cover: key.cover,
            log: Vec::new(),
            summary: Summary::default(),
            noted: Noted::default(),
            started_at: 0,
            changed_at: 0,
            checked_in: 0,
            outdated_in: 0,
            dbg_runs: 0,
        });
        *self.variants.entry(key.callee.clone()).or_default() += 1;
        self.frame_at.insert(key, id);
        id
    }

    fn receive(
        &mut self,
        id: FrameId,
        parameters: &[CodeParameter],
        passed: Vec<Argument>,
        given: &[Option<Given>],
    ) {
        let environment = self.frames[id.0].environment;
        let summaries = given
            .iter()
            .map(|given| given.map(|given| self.summary_of_given(given)))
            .collect::<Vec<_>>();
        let known = &mut self.frames[id.0].given;
        if known.len() < summaries.len() {
            known.resize(summaries.len(), Summary::default());
        }
        let mut finds_more = false;
        for (known, new) in known.iter_mut().zip(summaries) {
            let joined = known.or(new.unwrap_or_default());
            finds_more |= joined != *known;
            *known = joined;
        }
        if finds_more {
            self.environments.change(environment);
        }
        let merged = match &self.frames[id.0].arguments {
            Some(known) if *known == passed => return,
            Some(known) => {
                let joined = self.joined_arguments(known, &passed);
                if self.frames[id.0].times_joined >= JOINS_IN_DETAIL {
                    self.without_details(joined)
                } else {
                    joined
                }
            }
            None => passed,
        };
        if self.frames[id.0].arguments.as_ref() == Some(&merged) {
            return;
        }
        self.frames[id.0].times_joined += 1;
        self.bind(id, parameters, &merged);
        self.frames[id.0].arguments = Some(merged);
        self.environments.change(environment);
    }

    fn without_details(&self, arguments: Vec<Argument>) -> Vec<Argument> {
        arguments
            .into_iter()
            .map(|argument| Argument {
                content: match argument.content {
                    Content::Passed(slot, value) => {
                        Content::Passed(slot, self.domain.without_details(&value))
                    }
                    Content::Known(value) => Content::Known(self.domain.without_details(&value)),
                    Content::AnyNumberOf(value) => {
                        Content::AnyNumberOf(self.domain.without_details(&value))
                    }
                    content => content,
                },
                name: argument.name,
            })
            .collect()
    }

    fn joined_arguments(&self, known: &[Argument], new: &[Argument]) -> Vec<Argument> {
        let held = |argument: &Argument| match &argument.content {
            Content::Passed(_, value) | Content::Known(value) | Content::AnyNumberOf(value) => {
                value.clone()
            }
            Content::Waiting(_) => Value::unknown(),
            Content::Empty => Value::impossible(),
        };
        let pairs = known
            .iter()
            .zip(new)
            .map(|(known, new)| {
                let content = match (&known.content, &new.content) {
                    (known, new) if known == new => known.clone(),
                    (Content::Passed(left, _), Content::Passed(right, _)) => Content::Passed(
                        Slot {
                            marks: left.marks.or(right.marks),
                            ..*left
                        },
                        self.domain.join(&held(known), &held(new)),
                    ),
                    (Content::Passed(slot, _), Content::Known(_))
                    | (Content::Known(_), Content::Passed(slot, _)) => {
                        Content::Passed(*slot, self.domain.join(&held(known), &held(new)))
                    }
                    (Content::Known(_), Content::Known(_)) => {
                        Content::Known(self.domain.join(&held(known), &held(new)))
                    }
                    _ => return None,
                };
                (known.name == new.name).then(|| Argument {
                    name: known.name.clone(),
                    content,
                })
            })
            .collect::<Option<Vec<_>>>();
        match pairs {
            Some(pairs) if known.len() == new.len() => pairs,
            _ => vec![Argument::any_number_of(
                self.domain.join_all(known.iter().chain(new).map(held)),
            )],
        }
    }

    fn stop_if_known_unclean(&self, id: FrameId) -> Traced<()> {
        if self.frames[id.0].is_unclean && self.attempt.is_some_and(|attempt| attempt.doubts == 0) {
            return Err(Stop::Unclean);
        }
        Ok(())
    }

    fn may_reuse(&mut self, id: FrameId) -> bool {
        if self.frames[id.0].dbg_runs > 100
            && self.frames[id.0].dbg_runs % 200 == 1
            && !self.frames[id.0].is_active
            && let Some(path) = std::env::var_os("SLINKER_DBG")
        {
            let f = &self.frames[id.0];
            let calls = f
                .noted
                .calls
                .iter()
                .filter(|(c, at)| self.frames[c.0].changed_at > **at)
                .map(|(c, _)| format!("newer {} {:?}", self.frames[c.0].label, c))
                .chain(
                    f.noted
                        .calls
                        .keys()
                        .filter(|c| {
                            self.frames[c.0].checked_in != self.pass && !self.frames[c.0].is_active
                        })
                        .map(|c| {
                            format!(
                                "unchecked {} {:?} in {} out {} ev {} env {}",
                                self.frames[c.0].label,
                                c,
                                self.frames[c.0].checked_in,
                                self.frames[c.0].outdated_in,
                                self.frames[c.0].started_at < self.everything_changed_at,
                                self.environments.dbg_why(&self.frames[c.0].noted)
                            )
                        }),
                )
                .collect::<Vec<_>>();
            let text = format!(
                "WHY {} {:?} runs {} in {} out {} ev {} env {} calls {:?} own {:?}/{} above {:?}",
                f.label,
                id,
                f.dbg_runs,
                f.checked_in,
                f.outdated_in,
                f.started_at < self.everything_changed_at,
                self.environments.dbg_why(&f.noted),
                calls,
                f.noted.calls.get(&id),
                f.changed_at,
                self.frame.map(|f| self.frames[f.0].label.to_string())
            );
            use std::io::Write as _;
            let mut out = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .unwrap();
            writeln!(out, "{text}").unwrap();
        }
        let frame = &self.frames[id.0];
        frame.is_active || self.is_current(id) && self.has_settled(id)
    }

    fn dbg_report(&self) {
        use std::io::Write as _;
        let Some(path) = std::env::var_os("SLINKER_DBG") else {
            return;
        };
        let mut by = BTreeMap::<Atom, (usize, usize)>::new();
        for frame in &self.frames {
            let entry = by.entry(frame.label.clone()).or_default();
            entry.0 += 1;
            entry.1 += frame.dbg_runs;
        }
        let mut by = by.into_iter().collect::<Vec<_>>();
        by.sort_by_key(|(_, (_, runs))| std::cmp::Reverse(*runs));
        let mut out = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        writeln!(
            out,
            "pass {} runs {} frames {} evals {} ms {} now {} depth {} classes {} route {:?}",
            self.pass,
            self.runs,
            self.frames.len(),
            self.evaluations.len(),
            DBG_START
                .get_or_init(std::time::Instant::now)
                .elapsed()
                .as_millis(),
            self.environments.now(),
            self.stack.len(),
            self.domain.0.len(),
            self.stack
                .iter()
                .map(|f| self.frames[f.0].label.to_string())
                .collect::<Vec<_>>()
                .join(">")
        )
        .unwrap();
        let mut kinds = BTreeMap::<Atom, std::collections::HashSet<Callee>>::new();
        for frame in &self.frames {
            kinds
                .entry(frame.label.clone())
                .or_default()
                .insert(frame.callee.clone());
        }
        let mut many = by
            .iter()
            .map(|(name, (frames, _))| (*frames, kinds[name].len(), name.to_string()))
            .collect::<Vec<_>>();
        many.sort_by_key(|entry| std::cmp::Reverse(entry.0));
        fn brief(value: &Value, depth: usize) -> String {
            let parts = value
                .parts()
                .iter()
                .map(|part| match part {
                    Part::Inert(classes) => format!("Inert#{}", classes.len()),
                    Part::Object(object) => format!(
                        "Obj{:?}{}",
                        object
                            .classes
                            .iter()
                            .map(|c| c.to_string())
                            .collect::<Vec<_>>(),
                        if depth == 0 {
                            String::new()
                        } else {
                            format!(
                                "[{}|{}]",
                                object
                                    .contents
                                    .values()
                                    .iter()
                                    .take(4)
                                    .map(|v| brief(v, depth - 1))
                                    .collect::<Vec<_>>()
                                    .join(","),
                                brief(&object.attributes, depth - 1)
                            )
                        }
                    ),
                    Part::Constant(value) => format!("{:?}", value.data).chars().take(40).collect(),
                    Part::Installed(_, name) => format!("fn {name}"),
                    Part::Function(closure) => {
                        format!("fn<{}>@{:?}", closure.label, closure.environment)
                    }
                    part => format!("{part:?}").chars().take(28).collect(),
                })
                .collect::<Vec<_>>();
            format!(
                "{}{}",
                parts.join("+"),
                if value.may_be_anything() { "+ANY" } else { "" }
            )
        }
        if self.runs % 10000 == 0 {
            for (_, _, name) in many.iter().take(9) {
                for (key, _) in self
                    .frame_at
                    .iter()
                    .filter(|(key, id)| {
                        self.frames[id.0].label.as_str() == name
                            && !matches!(key.callee, Callee::OnUnknown(_))
                    })
                    .take(9)
                {
                    let facts = match &key.inputs {
                        Inputs::Exactly(facts) => facts
                            .iter()
                            .map(|(name, fact)| {
                                format!(
                                    "{}={}",
                                    name.as_ref().map_or("", |n| n.as_str()),
                                    match fact {
                                        Fact::Value(value, marks) => format!(
                                            "{} {}",
                                            brief(value, 2),
                                            format!("{marks:?}")
                                                .replace(": false", "-")
                                                .replace(": true", "!")
                                                .chars()
                                                .take(60)
                                                .collect::<String>()
                                        ),
                                        Fact::AnyNumberOf(value) => format!("*{}", brief(value, 1)),
                                        Fact::Code(_) => "code".into(),
                                        Fact::Empty => "empty".into(),
                                    }
                                )
                            })
                            .collect::<Vec<_>>()
                            .join(" ; "),
                        Inputs::Any => "SHARED".into(),
                    };
                    writeln!(
                        out,
                        "VARIANT {name} disp {:?} cover {:?} certain {} caller {} :: {}",
                        key.dispatched.as_ref().map(|d| format!(
                            "{} {} {}",
                            d.generic,
                            brief(&d.object, 1),
                            format!("{:?}", d.remaining)
                                .chars()
                                .take(50)
                                .collect::<String>()
                        )),
                        key.cover,
                        key.is_certain,
                        key.caller.is_some(),
                        facts.chars().take(420).collect::<String>()
                    )
                    .unwrap();
                }
            }
        }
        writeln!(out, "MANY {:?}", many.iter().take(25).collect::<Vec<_>>()).unwrap();
        for (name, (frames, runs)) in by.iter().take(12) {
            writeln!(out, "   {name}: {frames} inputs {runs} runs").unwrap();
        }
    }

    fn has_settled(&mut self, id: FrameId) -> bool {
        let frame = &self.frames[id.0];
        self.environments.are_unchanged(&frame.noted)
            && frame
                .noted
                .calls
                .get(&id)
                .is_none_or(|changed_at| *changed_at >= frame.changed_at)
    }

    fn is_current(&mut self, id: FrameId) -> bool {
        let frame = &mut self.frames[id.0];
        if frame.is_active || frame.checked_in == self.pass {
            return true;
        }
        if frame.checked_in == 0
            || frame.outdated_in == self.pass
            || frame.started_at < self.everything_changed_at
            || !self.environments.are_unchanged(&frame.noted)
        {
            frame.outdated_in = self.pass;
            return false;
        }
        let checked_in = std::mem::replace(&mut frame.checked_in, self.pass);
        let noted = std::mem::take(&mut frame.noted);
        let is_current = self.are_calls_current(&noted);
        let frame = &mut self.frames[id.0];
        frame.noted = noted;
        if !is_current {
            frame.checked_in = checked_in;
            frame.outdated_in = self.pass;
        }
        is_current
    }

    pub(super) fn have_kept_their_results(&self, noted: &Noted) -> bool {
        noted
            .calls
            .iter()
            .all(|(called, changed_at)| self.frames[called.0].changed_at <= *changed_at)
    }

    pub(super) fn are_calls_current(&mut self, noted: &Noted) -> bool {
        self.have_kept_their_results(noted)
            && noted.calls.keys().all(|called| self.is_current(*called))
    }

    pub(super) fn is_platform(&self, owner: Owner) -> bool {
        match owner {
            Owner::Base => true,
            Owner::Package(package) => self.state.packages.is_platform(package),
        }
    }

    pub(super) fn call_on_unknown(
        &mut self,
        dispatch: &OnUnknownObject,
        site: &Site,
    ) -> Traced<Value> {
        let key = FrameKey {
            callee: Callee::OnUnknown(dispatch.clone()),
            inputs: Inputs::Any,
            dispatched: None,
            cover: Cover::None,
            is_certain: false,
            is_watched: self.may_survive_a_failure(),
            caller: None,
        };
        let id = match self.frame_at.get(&key) {
            Some(known) => *known,
            None => self.new_frame(
                key,
                dispatch.owner,
                dispatch.generic.clone(),
                dispatch.scope,
                None,
                site,
            ),
        };
        self.stop_if_known_unclean(id)?;
        if self.may_reuse(id) {
            self.count_marks(self.frames[id.0].marks);
            self.frames[id.0].was_reentered |= self.frames[id.0].is_active;
        } else {
            self.frames[id.0].above = self.frame;
            self.frames[id.0].site = site.clone();
            loop {
                self.run_frame(id, Running::OnUnknown(dispatch, site), Cover::None)?;
                if self.has_settled(id) {
                    break;
                }
            }
        }
        Ok(self.finished(id, site, Vec::new()))
    }

    fn finished(&mut self, id: FrameId, site: &Site, given: Vec<Option<Given>>) -> Value {
        let noted = std::mem::take(&mut self.frames[id.0].noted);
        self.environments.note_current_values_of(&noted);
        self.frames[id.0].noted = noted;
        self.environments
            .note_call(id, self.frames[id.0].changed_at);
        self.log_call(id, site.span.clone(), given);
        self.frames[id.0].returned.clone()
    }

    fn run_frame(&mut self, id: FrameId, running: Running<'_>, cover: Cover) -> Traced<()> {
        DBG_START.get_or_init(|| std::time::Instant::now());
        self.runs += 1;
        if matches!(
            self.frames[id.0].label.as_str(),
            "Rd2HTML" | "Rd2txt" | "Rd2latex" | "transformMethod" | "parse_Rd"
        ) && self.frames[id.0].dbg_runs == 0
            && let Some(path) = std::env::var_os("SLINKER_DBG")
        {
            use std::io::Write as _;
            let mut out = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .unwrap();
            writeln!(
                out,
                "HELP {} {}",
                self.frames.len(),
                self.stack
                    .iter()
                    .rev()
                    .take(14)
                    .map(|f| self.frames[f.0].label.to_string())
                    .collect::<Vec<_>>()
                    .join("<")
            )
            .unwrap();
        }
        if self.runs % 2000 == 0 {
            self.dbg_report();
        }
        self.frames[id.0].dbg_runs += 1;
        let environment = self.frames[id.0].environment;
        let shared = &self.environments.get_mut(environment).shared;
        let current = running
            .parameters()
            .iter()
            .filter(|parameter| !shared.contains(&parameter.name))
            .map(|parameter| (parameter.name.clone(), Current::Argument))
            .collect();
        self.environments.start_run(
            environment,
            Flow {
                current,
                version: 0,
                promises_running: 0,
            },
        );
        let started_at = self.environments.now();
        let outer_noted = self.environments.begin_noting();
        let frame = &mut self.frames[id.0];
        frame.is_active = true;
        frame.assigned_at_exits = None;
        frame.on_exit.clear();
        let outer_cover = std::mem::replace(&mut self.cover, cover);
        let outer_alternatives = self.alternatives;
        if cover != outer_cover {
            self.alternatives = 0;
        }
        let outer_log = std::mem::take(&mut self.log);
        let handlers = std::mem::take(&mut self.handlers);
        let may_survive = self.may_survive_a_failure()
            || match running {
                Running::Function(code) => self.may_leave_otherwise(self.frames[id.0].owner, code),
                Running::OnUnknown(..) => false,
            };
        let is_watched = std::mem::replace(&mut self.is_watched, may_survive);
        let watchers = std::mem::take(&mut self.watchers);
        let cleanups = std::mem::take(&mut self.cleanups);
        let exits = (self.exits, self.exits_elsewhere);
        let named = self.outside_classes_named;
        let above = self.frame.replace(id);
        let site = self.site_running.take();
        self.stack.push(id);
        let ran = self.run_body(id, running, environment);
        self.stack.pop();
        self.site_running = site;
        self.frame = above;
        self.cleanups = cleanups;
        self.handlers = handlers;
        self.watchers = watchers;
        self.is_watched = is_watched;
        let log = std::mem::replace(&mut self.log, outer_log);
        self.cover = outer_cover;
        self.alternatives = outer_alternatives;
        let marks = Marks {
            leaves_elsewhere: self.exits_elsewhere != exits.1,
            names_outside_classes: self.outside_classes_named != named,
            missing: Missing::Never,
        };
        self.exits = exits.0;
        let mut noted = self.environments.end_noting(outer_noted);
        if let Err(stop) = ran {
            let frame = &mut self.frames[id.0];
            frame.is_active = false;
            frame.checked_in = 0;
            frame.is_unclean |= matches!(stop, Stop::Unclean);
            self.environments
                .end_run(environment, frame.assigned_before.clone(), false);
            return Err(stop);
        }
        noted.settle_own(environment);
        let mut summary = self.summarize(&log);
        let frame = &mut self.frames[id.0];
        let mut marks = marks;
        if frame.was_reentered {
            marks = marks.or(frame.marks);
            summary = summary.or(frame.summary);
        }
        let differs = marks != frame.marks || summary != frame.summary;
        frame.marks = marks;
        frame.summary = summary;
        frame.log = log;
        frame.noted = noted;
        frame.started_at = started_at;
        frame.checked_in = self.pass;
        frame.outdated_in = 0;
        frame.is_active = false;
        let assigned = frame.assigned_at_exits.take().unwrap_or_default();
        let assigns_otherwise = assigned != frame.assigned_before;
        frame.assigned_before.clone_from(&assigned);
        if differs {
            frame.changed_at = self.environments.advance();
        }
        self.environments
            .end_run(environment, assigned, assigns_otherwise);
        Ok(())
    }

    fn run_body(
        &mut self,
        id: FrameId,
        running: Running<'_>,
        environment: EnvironmentId,
    ) -> Traced<()> {
        let value = match running {
            Running::Function(code) => self.evaluate(&code.body, environment)?,
            Running::OnUnknown(dispatch, site) => {
                self.run_on_unknown(dispatch, environment, site)?
            }
        };
        if !value.is_impossible() {
            self.leave_frame(id, &value);
        }
        self.cleanups += 1;
        for code in self.frames[id.0].on_exit.clone() {
            self.evaluate(&code, environment)?;
        }
        Ok(())
    }

    pub(super) fn leave_frame(&mut self, id: FrameId, value: &Value) {
        let joined = self.domain.join(&self.frames[id.0].returned, value);
        if !joined.is_same_as(&self.frames[id.0].returned) {
            self.frames[id.0].returned = joined;
            self.frames[id.0].changed_at = self.environments.advance();
        }
        let assigned = &self
            .environments
            .get(self.frames[id.0].environment)
            .assigned;
        let merged = match &self.frames[id.0].assigned_at_exits {
            Some(known) => known.intersection(assigned).cloned().collect(),
            None => assigned.clone(),
        };
        self.frames[id.0].assigned_at_exits = Some(merged);
    }

    pub(super) fn follows_unknown_calls(&self) -> bool {
        match self.cover {
            Cover::None => false,
            Cover::Function => true,
            Cover::Hook => !self.every_hook_is_covered,
        }
    }

    fn cover_of(&self, callee: &Callee) -> Cover {
        let Callee::Installed(Owner::Package(package), name) = callee else {
            return self.cover;
        };
        if self.cover == Cover::None && self.idempotent.contains(&(*package, name.clone())) {
            if name == ".onLoad" && self.frame.is_none() {
                Cover::Hook
            } else {
                Cover::Function
            }
        } else {
            self.cover
        }
    }

    fn record_dispatch(&mut self, id: FrameId, new: Dispatched) {
        let environment = self.frames[id.0].environment;
        let merged = match &self.frames[id.0].dispatched {
            None => new,
            Some(known) if *known == new => return,
            Some(known) => Dispatched {
                generic: known.generic.clone(),
                owner: known.owner,
                object: self.domain.join(&known.object, &new.object),
                remaining: known.remaining.or(&new.remaining),
            },
        };
        if self.frames[id.0].dispatched.as_ref() == Some(&merged) {
            return;
        }
        self.environments
            .describe_dispatch(&self.domain, environment, &merged.generic);
        self.frames[id.0].dispatched = Some(merged);
        self.environments.change(environment);
    }

    fn bind(&mut self, id: FrameId, parameters: &[CodeParameter], arguments: &[Argument]) {
        let environment = self.frames[id.0].environment;
        let matched = Matched::new(
            parameters.iter().map(|parameter| parameter.name.as_str()),
            arguments,
            |values| self.domain.join_all(values),
        );
        if parameters.iter().any(|parameter| parameter.name == "...") {
            let mut dots = matched.dots.clone();
            dots.extend(matched.spread.clone().map(Argument::any_number_of));
            self.bind_dots(environment, dots);
        }
        for parameter in parameters {
            let name = &parameter.name;
            if name == "..." {
                continue;
            }
            let given = matched
                .given
                .get(name)
                .filter(|argument| argument.content != Content::Empty);
            if let Some(argument) = given {
                self.environments
                    .bind_argument(&self.domain, environment, name, &argument.content);
                self.frames[id.0].given_names.insert(name.clone());
                continue;
            }
            if let Some(spread) = &matched.spread {
                self.environments.bind_argument(
                    &self.domain,
                    environment,
                    name,
                    &Content::Known(spread.clone()),
                );
                self.frames[id.0].given_names.insert(name.clone());
            }
            self.frames[id.0].omitted.insert(name.clone());
            match &parameter.default {
                Some(default) => self.environments.bind_argument(
                    &self.domain,
                    environment,
                    name,
                    &Content::Waiting(Arc::new(Promise {
                        code: default.clone(),
                        environment,
                        frame: Some(id),
                    })),
                ),
                None => self.environments.bind_missing(environment, name),
            }
        }
    }

    fn bind_dots(&mut self, environment: EnvironmentId, dots: Vec<Argument>) {
        self.environments.get_mut(environment).dots = Some(dots);
    }

    pub(super) fn list_arguments(
        &mut self,
        list: &Value,
        environment: EnvironmentId,
    ) -> Vec<Vec<Argument>> {
        let mut ways = Vec::new();
        if list.may_be_anything() {
            ways.push(vec![Argument::any_number_of(Value::unknown())]);
        }
        for part in list.parts() {
            ways.push(match part {
                Part::Object(object) => match &object.contents {
                    Contents::Ordered(elements) => elements
                        .iter()
                        .map(|(name, value)| Argument {
                            name: name.clone(),
                            content: self.passed_by_do_call(value, environment),
                        })
                        .collect(),
                    contents => {
                        let (fields, rest) = self.domain.fields(contents);
                        fields
                            .into_iter()
                            .map(|(name, value)| Argument {
                                name: Some(name),
                                content: self.passed_by_do_call(&value, environment),
                            })
                            .chain(
                                (!rest.is_impossible())
                                    .then(|| Argument::any_number_of(self.evaluated_later(rest))),
                            )
                            .collect()
                    }
                },
                Part::Constant(value) => self
                    .elements_of_constant(value)
                    .into_iter()
                    .map(|(name, value)| Argument {
                        name,
                        content: Content::Known(value),
                    })
                    .collect(),
                Part::Plain => vec![Argument::any_number_of(Value::plain())],
                Part::Inert(_) => vec![Argument::any_number_of(part.clone().into())],
                _ => continue,
            });
        }
        ways
    }

    fn evaluated_later(&self, value: Value) -> Value {
        if value
            .parts()
            .iter()
            .any(|part| matches!(part, Part::Code(_)))
        {
            Value::unknown()
        } else {
            value
        }
    }

    fn passed_by_do_call(&self, value: &Value, environment: EnvironmentId) -> Content {
        match value.parts() {
            [Part::Code(Code::Name(name))] if !value.may_be_anything() && name.is_empty() => {
                Content::Empty
            }
            [Part::Code(code)] if !value.may_be_anything() => Content::Waiting(Arc::new(Promise {
                code: code.clone(),
                environment,
                frame: self.frame,
            })),
            _ => Content::Known(self.evaluated_later(value.clone())),
        }
    }
}

fn may_run_early(code: &Code) -> bool {
    const CHANGES_THE_CALLER: [&str; 20] = [
        "<-",
        "<<-",
        "=",
        "->",
        "assign",
        "attr<-",
        "break",
        "delayedAssign",
        "eval",
        "evalq",
        "for",
        "makeActiveBinding",
        "missing",
        "next",
        "on.exit",
        "remove",
        "return",
        "rm",
        "substitute",
        "sys.function",
    ];
    match code {
        Code::Call(call) => {
            !matches!(&call.function, Code::Name(name) | Code::Character(Some(name))
                if CHANGES_THE_CALLER.contains(&name.as_str()))
                && may_run_early(&call.function)
                && call
                    .arguments
                    .iter()
                    .filter_map(|argument| argument.value.as_ref())
                    .all(may_run_early)
        }
        _ => true,
    }
}

fn names_kept_by_inner_code(code: &Code, names: &mut BTreeSet<Atom>) {
    const KEEPERS: [&str; 7] = [
        "on.exit",
        "delayedAssign",
        "~",
        "makeActiveBinding",
        "<<-",
        "environment",
        "local",
    ];
    match code {
        Code::Function(function) => {
            all_names(&function.body, names);
            for parameter in &function.parameters {
                if let Some(default) = &parameter.default {
                    all_names(default, names);
                }
            }
        }
        Code::Call(call) => {
            if matches!(&call.function, Code::Name(name) if KEEPERS.contains(&name.as_str())) {
                all_names(code, names);
                return;
            }
            names_kept_by_inner_code(&call.function, names);
            for argument in &call.arguments {
                if let Some(value) = &argument.value {
                    names_kept_by_inner_code(value, names);
                }
            }
        }
        _ => {}
    }
}

pub(super) fn all_names(code: &Code, names: &mut BTreeSet<Atom>) {
    match code {
        Code::Name(name) => {
            names.insert(name.clone());
        }
        Code::Function(function) => {
            all_names(&function.body, names);
            for parameter in &function.parameters {
                if let Some(default) = &parameter.default {
                    all_names(default, names);
                }
            }
        }
        Code::Call(call) => {
            all_names(&call.function, names);
            for argument in &call.arguments {
                if let Some(value) = &argument.value {
                    all_names(value, names);
                }
            }
        }
        _ => {}
    }
}

static DBG_START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

#[cfg(target_os = "linux")]
#[allow(suspicious_runtime_symbol_definitions)]
unsafe extern "C" {
    fn signal(n: i32, h: extern "C" fn(i32)) -> usize;
    fn setitimer(w: i32, n: *const [i64; 4], o: *mut [i64; 4]) -> i32;
    fn backtrace(b: *mut usize, n: i32) -> i32;
    fn tgkill(p: i32, t: i32, s: i32) -> i32;
    fn write(fd: i32, b: *const usize, n: usize) -> isize;
}
#[cfg(target_os = "linux")]
static DBG_FD: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);
#[cfg(target_os = "linux")]
extern "C" fn dbg_tick(_: i32) {
    let mut b = [0usize; 64];
    unsafe {
        backtrace(b.as_mut_ptr(), 64);
        write(
            DBG_FD.load(std::sync::atomic::Ordering::Relaxed),
            b.as_ptr(),
            512,
        );
    }
}
#[cfg(target_os = "linux")]
fn dbg_prof() {
    use std::os::fd::IntoRawFd as _;
    let Some(path) = std::env::var_os("SLINKER_PROF") else {
        return;
    };
    let path = std::path::PathBuf::from(format!("{}.{}", path.display(), std::process::id()));
    std::fs::copy("/proc/self/maps", format!("{}.maps", path.display())).ok();
    DBG_FD.store(
        std::fs::File::create(path).unwrap().into_raw_fd(),
        std::sync::atomic::Ordering::Relaxed,
    );
    unsafe {
        let mut b = [0usize; 64];
        backtrace(b.as_mut_ptr(), 64);
        signal(27, dbg_tick);
        setitimer(2, &[0, 10000, 0, 10000], std::ptr::null_mut());
    }
}
#[cfg(not(target_os = "linux"))]
fn dbg_prof() {}

#[cfg(target_os = "linux")]
#[used]
#[unsafe(link_section = ".init_array")]
static DBG_INIT: extern "C" fn() = {
    extern "C" fn init() {
        dbg_prof();
        if std::env::var_os("SLINKER_PROF").is_some() {
            std::thread::spawn(|| {
                std::thread::sleep(std::time::Duration::from_secs(12));
                let pid = std::process::id() as i32;
                let b = [1usize; 64];
                unsafe {
                    write(
                        DBG_FD.load(std::sync::atomic::Ordering::Relaxed),
                        b.as_ptr(),
                        512,
                    )
                };
                for t in std::fs::read_dir("/proc/self/task").unwrap() {
                    let tid = t
                        .unwrap()
                        .file_name()
                        .to_str()
                        .unwrap()
                        .parse::<i32>()
                        .unwrap();
                    unsafe { tgkill(pid, tid, 27) };
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                unsafe {
                    write(
                        DBG_FD.load(std::sync::atomic::Ordering::Relaxed),
                        b.as_ptr(),
                        512,
                    )
                };
            });
        }
    }
    init
};
