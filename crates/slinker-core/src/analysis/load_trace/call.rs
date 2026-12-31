use super::environment::{
    Argument, Content, Current, EnvironmentId, Flow, FrameId, Openness, Place, Promise,
};
use super::value::{Closure, Contents, Owner, Part, Value};
use super::{Cover, Finding, GIVEN_UP_CALLS, Limited, Logged, Stop, TRACED_CALLS, Traced, Tracer};
use crate::package::{Atom, BindingName, ClassName, KnownValue, PackageId, PackageProvider};
use crate::syntax::Span;
use crate::syntax::code::{Code, CodeArgument, CodeCall, CodeParameter, FunctionCode};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

const SEPARATE_RECURSIONS: usize = 2;
const ROUTE_CONTEXT: usize = 3;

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
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Shape {
    Any,
    Constant(Arc<KnownValue>),
    Plain,
    Function(Callee),
    Environment(EnvironmentId),
    Classes(Vec<ClassName>),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct FrameKey {
    callee: Callee,
    arguments: Vec<(Option<Atom>, Vec<Shape>)>,
    site: Site,
    context: Vec<(Callee, Site)>,
    below_itself: usize,
}

#[derive(Clone, Debug)]
pub(super) struct Dispatched {
    pub(super) generic: Atom,
    pub(super) owner: Owner,
    pub(super) object: Value,
    pub(super) remaining: Option<Vec<ClassName>>,
}

pub(super) struct Frame {
    pub(super) callee: Callee,
    pub(super) owner: Owner,
    pub(super) label: Atom,
    pub(super) environment: EnvironmentId,
    pub(super) callers: Vec<EnvironmentId>,
    pub(super) above: Option<FrameId>,
    pub(super) called_at: Option<Span>,
    pub(super) site: Site,
    pub(super) arguments: Vec<Argument>,
    pub(super) given: BTreeSet<Atom>,
    pub(super) omitted: BTreeSet<Atom>,
    pub(super) returned: Value,
    pub(super) assigned_at_exits: Option<BTreeSet<Atom>>,
    pub(super) on_exit: Vec<Code>,
    pub(super) dispatched: Option<Dispatched>,
    pub(super) first_parameter: Option<Atom>,
    pub(super) was_merged: bool,
    pub(super) pass: usize,
    pub(super) is_active: bool,
    leaves_elsewhere: bool,
    names_outside_classes: bool,
    ran_with_handlers: bool,
    pub(super) cover: Cover,
    versions: Vec<(EnvironmentId, u64)>,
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
            .find_map(
                |environment| match self.environments.get(environment).place {
                    Place::Frame(frame) => Some(frame),
                    _ => None,
                },
            )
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
            .find_map(
                |environment| match &self.environments.get(environment).place {
                    Place::Namespace(package) | Place::Private(package, _) => {
                        Some(Owner::Package(*package))
                    }
                    _ => None,
                },
            )
            .unwrap_or(Owner::Base)
    }

    pub(super) fn unknown_call(&mut self, arguments: &[Argument], site: &Site) -> Traced<Value> {
        let text = site
            .span
            .as_ref()
            .and_then(|span| self.sources.text(span))
            .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
            .unwrap_or_default();
        let shown = text
            .char_indices()
            .nth(60)
            .map_or(text.len(), |(end, _)| end);
        self.report(Finding::UnknownFunction(text[..shown].into()));
        if !self.follows_unknown_calls() {
            return Ok(Value::unfollowed());
        }
        for value in self.argument_values(arguments)? {
            self.expose(&value)?;
        }
        Ok(Value::unknown())
    }

    pub(super) fn expose(&mut self, value: &Value) -> Traced<()> {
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
                                    self.environments.get(*environment).place,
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
                        let environment = self.environments.get(environment);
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

    fn shape(&self, content: &Content) -> Vec<Shape> {
        let Content::Known(value) = content else {
            return vec![Shape::Any];
        };
        if value.may_be_anything() {
            return vec![Shape::Any];
        }
        let shapes = value
            .parts()
            .iter()
            .map(|part| match part {
                Part::Constant(value) => Some(Shape::Constant(Arc::clone(value))),
                Part::Plain | Part::Unfollowed => Some(Shape::Plain),
                Part::Function(closure) => Some(Shape::Function(Callee::Closure(
                    Arc::clone(&closure.code),
                    closure.environment,
                ))),
                Part::Installed(owner, name) => {
                    Some(Shape::Function(Callee::Installed(*owner, name.clone())))
                }
                Part::Environment(environment) => Some(Shape::Environment(*environment)),
                Part::Object(object) if !object.classes.is_empty() => {
                    Some(Shape::Classes(object.classes.clone()))
                }
                Part::Object(_)
                | Part::Inert(_)
                | Part::RoutineAddress(_)
                | Part::Code(_)
                | Part::AnyCode => None,
            })
            .collect::<Option<Vec<_>>>();
        shapes.unwrap_or_else(|| vec![Shape::Any])
    }

    fn context(&self) -> Vec<(Callee, Site)> {
        std::iter::successors(self.frame, |frame| self.frames[frame.0].above)
            .take(ROUTE_CONTEXT)
            .map(|frame| {
                let frame = &self.frames[frame.0];
                (frame.callee.clone(), frame.site.clone())
            })
            .collect()
    }

    fn active_calls(&self, callee: &Callee, site: &Site) -> Vec<FrameId> {
        let is_base = matches!(callee, Callee::Installed(Owner::Base, _));
        std::iter::successors(self.frame, |frame| self.frames[frame.0].above)
            .filter(|frame| {
                let frame = &self.frames[frame.0];
                frame.callee == *callee && (!is_base || frame.site == *site)
            })
            .collect()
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
        let above = self.frame;
        let active = self.active_calls(callee, site);
        let repeated = active
            .iter()
            .copied()
            .find(|frame| self.frames[frame.0].arguments == arguments);
        let id = match repeated.or_else(|| {
            (active.len() >= SEPARATE_RECURSIONS)
                .then(|| active.first().copied())
                .flatten()
        }) {
            Some(active) => active,
            None => {
                let key = FrameKey {
                    callee: callee.clone(),
                    arguments: arguments
                        .iter()
                        .map(|argument| (argument.name.clone(), self.shape(&argument.content)))
                        .collect(),
                    site: site.clone(),
                    context: self.context(),
                    below_itself: active.len(),
                };
                match self.frame_at.get(&key) {
                    Some(known) => *known,
                    None => {
                        let id = FrameId(self.frames.len());
                        let environment = self
                            .environments
                            .at(Place::Frame(id), Some(closure.environment));
                        self.frames.push(Frame {
                            callee: callee.clone(),
                            owner,
                            label: closure.label.clone(),
                            environment,
                            callers: Vec::new(),
                            above,
                            called_at: site.span.clone(),
                            site: site.clone(),
                            arguments: arguments.to_vec(),
                            given: BTreeSet::new(),
                            omitted: BTreeSet::new(),
                            returned: Value::impossible(),
                            assigned_at_exits: None,
                            on_exit: Vec::new(),
                            dispatched: None,
                            first_parameter: closure
                                .code
                                .parameters
                                .first()
                                .map(|parameter| parameter.name.clone()),
                            was_merged: false,
                            pass: 0,
                            is_active: false,
                            leaves_elsewhere: false,
                            names_outside_classes: false,
                            ran_with_handlers: false,
                            cover: Cover::None,
                            versions: Vec::new(),
                        });
                        self.frame_at.insert(key, id);
                        if self.frames.len() - self.given_up > TRACED_CALLS
                            || self.given_up > GIVEN_UP_CALLS
                        {
                            self.frame = Some(id);
                            return Err(Stop::TooLong {
                                route: self.route(),
                            });
                        }
                        id
                    }
                }
            }
        };
        if !self.frames[id.0].is_active {
            let is_below_itself = std::iter::successors(above, |frame| self.frames[frame.0].above)
                .any(|frame| frame == id);
            if !is_below_itself {
                self.frames[id.0].above = above;
            }
        }
        if !self.frames[id.0].callers.contains(&caller) {
            self.changed |= !self.frames[id.0].callers.is_empty();
            self.frames[id.0].callers.push(caller);
        }
        if let Some(dispatched) = dispatched {
            self.record_dispatch(id, dispatched);
        }
        self.bind(id, &closure.code.parameters, arguments);
        let enclosing = self.flowing_enclosures(id);
        let may_reuse = {
            let frame = &self.frames[id.0];
            frame.pass == self.pass
                && (frame.is_active
                    || (frame.ran_with_handlers || self.handlers == 0)
                        && frame.cover == self.cover_of(callee))
        };
        if may_reuse {
            if self.frames[id.0].leaves_elsewhere {
                self.exits_elsewhere += 1;
            }
            self.outside_classes_named += usize::from(self.frames[id.0].names_outside_classes);
            for (environment, version) in enclosing {
                let ran_with = self.frames[id.0]
                    .versions
                    .iter()
                    .find(|(known, _)| *known == environment)
                    .map(|(_, version)| *version);
                if ran_with != Some(version) {
                    self.environments.share_all(environment);
                }
            }
            return Ok(self.frames[id.0].returned.clone());
        }
        let is_platform = self.is_platform(owner);
        if let Some(left) = &mut self.calls_left
            && (is_platform || left.of == Limited::AllCalls)
        {
            left.count = left.count.checked_sub(1).ok_or(Stop::PlatformTooLong)?;
        }
        self.run_frame(id, closure, enclosing)
    }

    pub(super) fn is_platform(&self, owner: Owner) -> bool {
        match owner {
            Owner::Base => true,
            Owner::Package(package) => self.state.packages.is_platform(package),
        }
    }

    fn run_frame(
        &mut self,
        id: FrameId,
        closure: &Closure,
        enclosing: Vec<(EnvironmentId, u64)>,
    ) -> Traced<Value> {
        let environment = self.frames[id.0].environment;
        let parameters = &closure.code.parameters;
        if self.frames[id.0].pass == 0 {
            let mut shared = BTreeSet::new();
            names_kept_by_inner_code(&closure.code.body, &mut shared);
            for parameter in parameters {
                if let Some(default) = &parameter.default {
                    names_kept_by_inner_code(default, &mut shared);
                }
            }
            self.environments.get_mut(environment).shared.extend(shared);
        }
        {
            let held = self.environments.get_mut(environment);
            held.assigned.clear();
            held.flow = Some(Flow {
                current: parameters
                    .iter()
                    .filter(|parameter| !held.shared.contains(&parameter.name))
                    .map(|parameter| (parameter.name.clone(), Current::Argument))
                    .collect(),
                version: 0,
                promises_running: 0,
            });
        }
        let frame = &mut self.frames[id.0];
        frame.versions = enclosing;
        frame.pass = self.pass;
        frame.is_active = true;
        frame.ran_with_handlers = self.handlers > 0;
        frame.assigned_at_exits = None;
        frame.on_exit.clear();
        self.log.push(Logged::Frame(id));
        let callee = frame.callee.clone();
        let cover = self.cover_of(&callee);
        self.frames[id.0].cover = cover;
        let outer_cover = std::mem::replace(&mut self.cover, cover);
        let outer_alternatives = self.alternatives;
        if cover != outer_cover {
            self.alternatives = 0;
        }
        let elsewhere = self.exits_elsewhere;
        let named = self.outside_classes_named;
        let above = self.frame.replace(id);
        let site = self.site_running.take();
        let exits = self.exits;
        let outcome = self.evaluate(&closure.code.body, environment);
        let finished = outcome.and_then(|value| {
            if !value.is_impossible() {
                self.leave_frame(id, &value);
            }
            let cleanups = self.frames[id.0].on_exit.clone();
            self.cleanups += 1;
            for code in cleanups {
                self.evaluate(&code, environment)?;
            }
            self.cleanups -= 1;
            Ok(())
        });
        self.exits = exits;
        self.site_running = site;
        self.frame = above;
        self.cover = outer_cover;
        self.alternatives = outer_alternatives;
        self.frames[id.0].leaves_elsewhere = self.exits_elsewhere != elsewhere;
        self.frames[id.0].names_outside_classes = self.outside_classes_named != named;
        self.frames[id.0].is_active = false;
        let held = self.environments.get_mut(environment);
        held.flow = None;
        held.assigned = self.frames[id.0]
            .assigned_at_exits
            .take()
            .unwrap_or_default();
        finished?;
        Ok(self.frames[id.0].returned.clone())
    }

    pub(super) fn leave_frame(&mut self, id: FrameId, value: &Value) {
        let joined = self.domain.join(&self.frames[id.0].returned, value);
        if !joined.is_same_as(&self.frames[id.0].returned) {
            self.frames[id.0].returned = joined;
            self.changed = true;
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
        self.environments
            .describe_dispatch(&self.domain, environment, &new.generic);
        let merged = match &self.frames[id.0].dispatched {
            None => {
                self.frames[id.0].dispatched = Some(new);
                return;
            }
            Some(known) => Dispatched {
                generic: known.generic.clone(),
                owner: known.owner,
                object: self.domain.join(&known.object, &new.object),
                remaining: known
                    .remaining
                    .clone()
                    .filter(|remaining| Some(remaining) == new.remaining.as_ref()),
            },
        };
        self.frames[id.0].dispatched = Some(merged);
    }

    fn flowing_enclosures(&self, id: FrameId) -> Vec<(EnvironmentId, u64)> {
        let above =
            std::iter::successors(self.frames[id.0].above, |frame| self.frames[frame.0].above)
                .map(|frame| self.frames[frame.0].environment);
        self.environments
            .ancestors(self.frames[id.0].environment)
            .skip(1)
            .chain(above)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter_map(|environment| {
                let flow = self.environments.get(environment).flow.as_ref()?;
                Some((environment, flow.version))
            })
            .collect()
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
        if self.frames[id.0].arguments != arguments {
            self.frames[id.0].was_merged = true;
        }
        self.frames[id.0].arguments = arguments.to_vec();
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
                self.frames[id.0].given.insert(name.clone());
                continue;
            }
            if let Some(spread) = &matched.spread {
                self.environments.bind_argument(
                    &self.domain,
                    environment,
                    name,
                    &Content::Known(spread.clone()),
                );
                self.frames[id.0].given.insert(name.clone());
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
        let known = self.environments.get(environment).dots.clone();
        let merged = match known {
            None => dots,
            Some(known) if known == dots => return,
            Some(known) => {
                let mut value = Value::impossible();
                for argument in known.iter().chain(&dots) {
                    let held = match &argument.content {
                        Content::Known(value) | Content::AnyNumberOf(value) => value.clone(),
                        Content::Waiting(promise) => self
                            .forced_before
                            .iter()
                            .filter(|((known, ..), _)| known == promise)
                            .map(|(_, value)| value.clone())
                            .fold(Value::impossible(), |joined, value| {
                                self.domain.join(&joined, &value)
                            }),
                        Content::Empty => Value::impossible(),
                    };
                    value = self.domain.join(&value, &held);
                }
                let waiting = known
                    .iter()
                    .chain(&dots)
                    .any(|argument| matches!(argument.content, Content::Waiting(_)));
                if waiting {
                    value = Value::unknown();
                }
                let merged = vec![Argument::any_number_of(value)];
                if known == merged {
                    return;
                }
                self.environments.changed = true;
                merged
            }
        };
        self.environments.get_mut(environment).dots = Some(merged);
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
            [Part::Code(code)] if !value.may_be_anything() => Content::Waiting(Arc::new(Promise {
                code: code.clone(),
                environment,
                frame: self.frame,
            })),
            _ => Content::Known(self.evaluated_later(value.clone())),
        }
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
