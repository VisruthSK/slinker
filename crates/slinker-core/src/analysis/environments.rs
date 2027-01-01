use super::arguments::{MatchScope, match_arguments};
use super::invocation::{InvocationModel, OwnFormal};
use super::reflection::ProcessObservation;
use super::s3::{CallableId, callable_target};
use super::state::{AnalyzerState, ParsedSite};
use crate::Result;
use crate::analysis::{Need, NodeId};
use crate::package::{Atom, PackageId, PackageProvider};
use crate::syntax::{
    CallArgument, CallId, CallSite, CalledFunction, CalleeKind, EnvironmentOrigins, FunctionOrigin,
    ParsedExpression, PassedEnvironment, SourceId, SourceKey, SourceOrigin, Span, StaticArg,
    ValuePart, WrittenName,
};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

#[derive(Default)]
pub(super) struct EnvironmentModel {
    functions: Vec<FunctionEnvironments>,
}

struct FunctionEnvironments {
    node: NodeId,
    package: PackageId,
    binding: String,
    formals: Vec<String>,
    written: Vec<Write>,
    passed: Vec<Pass>,
    defaults: Vec<DefaultValue>,
    returned: Sources,
    returned_members: Sources,
}

struct Write {
    operation: Atom,
    names: Vec<WrittenName>,
    span: Span,
    sources: Sources,
}

struct DefaultValue {
    parameter: String,
    part: ValuePart,
    sources: Sources,
}

struct Pass {
    callee: CallableId,
    names: Vec<Option<Atom>>,
    argument: usize,
    part: ValuePart,
    has_dots: bool,
    sources: Sources,
}

#[derive(Default)]
struct Sources {
    known: Reach,
    parameters: Vec<(Atom, ValuePart)>,
    results: Vec<(CallableId, ValuePart)>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Frame {
    OwnOf(SourceId),
    CallerOf(SourceId),
}

#[derive(Clone, Default)]
struct Reach {
    frames: BTreeSet<Frame>,
    is_global: bool,
}

impl Reach {
    fn of(origins: &EnvironmentOrigins, source: SourceId) -> Self {
        let own = origins.is_own.then_some(Frame::OwnOf(source));
        let caller = origins.is_caller.then_some(Frame::CallerOf(source));
        Self {
            frames: own.into_iter().chain(caller).collect(),
            is_global: origins.is_global,
        }
    }

    fn absorb(&mut self, other: &Self) -> bool {
        let known = self.frames.len();
        self.frames.extend(&other.frames);
        let widened = self.frames.len() > known || other.is_global && !self.is_global;
        self.is_global |= other.is_global;
        widened
    }

    fn is_empty(&self) -> bool {
        self.frames.is_empty() && !self.is_global
    }
}

#[derive(Default)]
pub(super) struct WrittenLocals(HashMap<SourceId, HashSet<Atom>>);

impl WrittenLocals {
    pub(super) fn includes(&self, function: SourceId, name: &str) -> bool {
        self.0
            .get(&function)
            .is_some_and(|names| names.contains(name))
    }

    pub(super) fn includes_any_of(&self, function: SourceId) -> bool {
        self.0.contains_key(&function)
    }
}

#[derive(Default)]
struct Reached {
    parameters: HashMap<(CallableId, String, ValuePart), Reach>,
    results: HashMap<(CallableId, ValuePart), Reach>,
}

impl Reached {
    fn of(&self, callable: &CallableId, sources: &Sources) -> Reach {
        let parameters = sources.parameters.iter().filter_map(|(parameter, part)| {
            self.parameters
                .get(&(callable.clone(), parameter.as_str().to_owned(), *part))
        });
        let results = sources
            .results
            .iter()
            .filter_map(|result| self.results.get(result));
        let mut reach = sources.known.clone();
        for other in parameters.chain(results) {
            reach.absorb(other);
        }
        reach
    }
}

type ByCallable<'a> = HashMap<CallableId, Vec<&'a FunctionEnvironments>>;

impl Reached {
    fn dispatch(
        &mut self,
        generic: &CallableId,
        methods: &[CallableId],
        by_callable: &ByCallable<'_>,
    ) -> bool {
        let mut changed = false;
        for part in [ValuePart::Whole, ValuePart::Member] {
            let received = self.received(generic, part);
            let mut returned = Reach::default();
            for method in methods {
                if let Some(result) = self.results.get(&(method.clone(), part)) {
                    returned.absorb(result);
                }
                for function in by_callable.get(method).into_iter().flatten() {
                    for formal in &function.formals {
                        let parameter = (method.clone(), formal.clone(), part);
                        changed |= widen(&mut self.parameters, parameter, &received);
                    }
                }
            }
            changed |= widen(&mut self.results, (generic.clone(), part), &returned);
        }
        changed
    }

    fn received(&self, callable: &CallableId, part: ValuePart) -> Reach {
        let mut reach = Reach::default();
        for ((receiver, _, received), other) in &self.parameters {
            if receiver == callable && *received == part {
                reach.absorb(other);
            }
        }
        reach
    }
}

fn widen<K: Eq + std::hash::Hash>(reached: &mut HashMap<K, Reach>, key: K, reach: &Reach) -> bool {
    if reach.is_empty() {
        return false;
    }
    reached.entry(key).or_default().absorb(reach)
}

impl FunctionEnvironments {
    fn callable(&self) -> CallableId {
        CallableId {
            package: self.package,
            binding: self.binding.as_str().into(),
        }
    }
}

impl Pass {
    fn received_by<'a>(&self, formals: &'a [String]) -> Vec<&'a String> {
        if self.has_dots {
            let named = self.names[self.argument].as_deref().and_then(|name| {
                formals
                    .iter()
                    .find(|formal| *formal == name && *formal != "...")
            });
            return named.map_or_else(|| formals.iter().collect(), |formal| vec![formal]);
        }
        match match_arguments(
            self.names.iter().map(|name| name.as_deref()),
            formals,
            MatchScope::Signature,
        ) {
            Ok(matched) => {
                let received = (0..formals.len())
                    .find(|formal| matched.argument(*formal) == Some(self.argument))
                    .map(|formal| &formals[formal])
                    .or_else(|| formals.iter().find(|formal| *formal == "..."));
                received.into_iter().collect()
            }
            Err(_) => formals.iter().collect(),
        }
    }
}

impl EnvironmentModel {
    fn drop_unused_defaults(&mut self, invocations: &InvocationModel) {
        for function in &mut self.functions {
            let callable = function.callable();
            let formals = &function.formals;
            function.defaults.retain(|default| {
                invocations.may_use_default(&callable, formals, &default.parameter)
            });
        }
    }

    fn reached(&self, methods: &HashMap<CallableId, Vec<CallableId>>) -> Reached {
        let mut reached = Reached::default();
        let by_callable =
            self.functions
                .iter()
                .fold(HashMap::<_, Vec<_>>::new(), |mut functions, function| {
                    functions
                        .entry(function.callable())
                        .or_default()
                        .push(function);
                    functions
                });
        loop {
            let mut changed = false;
            for (generic, methods) in methods {
                changed |= reached.dispatch(generic, methods, &by_callable);
            }
            for function in &self.functions {
                let callable = function.callable();
                for (part, sources) in [
                    (ValuePart::Whole, &function.returned),
                    (ValuePart::Member, &function.returned_members),
                ] {
                    let returned = reached.of(&callable, sources);
                    changed |= widen(&mut reached.results, (callable.clone(), part), &returned);
                }
                for default in &function.defaults {
                    let reach = reached.of(&callable, &default.sources);
                    let parameter = (callable.clone(), default.parameter.clone(), default.part);
                    changed |= widen(&mut reached.parameters, parameter, &reach);
                }
                for pass in &function.passed {
                    let reach = reached.of(&callable, &pass.sources);
                    if reach.is_empty() {
                        continue;
                    }
                    for callee in by_callable.get(&pass.callee).into_iter().flatten() {
                        for formal in pass.received_by(&callee.formals) {
                            changed |= widen(
                                &mut reached.parameters,
                                (pass.callee.clone(), formal.clone(), pass.part),
                                &reach,
                            );
                        }
                    }
                }
            }
            if !changed {
                return reached;
            }
        }
    }
}

fn hides_its_function(call: &CallSite) -> bool {
    call.callee_kind != CalleeKind::DefinitelyExternal
        && !call.callee_functions.as_deref().is_some_and(|functions| {
            functions.iter().all(|function| {
                matches!(function, CalledFunction::Written(FunctionOrigin::Literal))
            })
        })
}

fn is_dots(argument: &CallArgument) -> bool {
    argument.name.is_none()
        && matches!(&argument.value, Some(StaticArg::Symbol(symbol)) if symbol == "...")
}

struct CallFlows<'a> {
    calls: HashMap<CallId, &'a CallSite>,
    passed: HashMap<CallId, Vec<&'a PassedEnvironment>>,
    followed: HashMap<(CallId, ValuePart), Rc<Followed>>,
}

#[derive(Default)]
struct Followed {
    known: Reach,
    parameters: HashSet<(Atom, ValuePart)>,
    results: HashSet<(CallableId, ValuePart)>,
}

impl<'a> CallFlows<'a> {
    fn of(expression: &'a ParsedExpression) -> Self {
        let mut passed = HashMap::<_, Vec<_>>::new();
        for pass in &expression.environments.passed {
            passed.entry(pass.call.clone()).or_default().push(pass);
        }
        Self {
            calls: expression
                .calls
                .iter()
                .map(|call| (call.id(), call))
                .collect(),
            passed,
            followed: HashMap::new(),
        }
    }
}

impl Followed {
    fn extend(&mut self, other: &Self) {
        self.known.absorb(&other.known);
        self.parameters.extend(other.parameters.iter().cloned());
        self.results.extend(other.results.iter().cloned());
    }
}

impl Followed {
    fn of(origins: &EnvironmentOrigins, source: SourceId) -> Self {
        Self {
            known: Reach::of(origins, source),
            parameters: origins.parameters.iter().cloned().collect(),
            results: HashSet::new(),
        }
    }
}

impl<P: PackageProvider> AnalyzerState<P> {
    pub(super) fn observe_environments(
        &self,
        site: ParsedSite<'_>,
        expression: &ParsedExpression,
    ) -> Result<()> {
        let flows = &expression.environments;
        let mut call_flows = CallFlows::of(expression);
        let mut written = Vec::new();
        for write in &flows.written {
            if let Some(call) = expression.calls.spanning(write.span)
                && !self.guards_active(site, &call.guards, &call.span.in_source(site.source))?
            {
                continue;
            }
            written.push(Write {
                operation: write.operation.clone(),
                names: write.names.clone(),
                span: write.span.in_source(site.source),
                sources: self.environment_sources(site, &mut call_flows, &write.origins)?,
            });
        }
        let mut passed = Vec::new();
        for pass in &flows.passed {
            let Some(call) = call_flows.calls.get(&pass.call).copied() else {
                continue;
            };
            if !self.guards_active(site, &call.guards, &call.span.in_source(site.source))? {
                continue;
            }
            let sources = self.environment_sources(site, &mut call_flows, &pass.origins)?;
            let fact = self.resolved_call(
                site.source,
                site.package,
                site.image,
                site.lexical_environment,
                call,
            )?;
            let Some(callee) = fact.target().and_then(callable_target) else {
                continue;
            };
            passed.push(Pass {
                callee,
                names: call
                    .arguments
                    .iter()
                    .map(|argument| argument.name.clone())
                    .collect(),
                argument: pass.argument,
                part: pass.part,
                has_dots: call.arguments.iter().any(is_dots),
                sources,
            });
        }
        let mut defaults = Vec::new();
        for default in &flows.defaults {
            defaults.push(DefaultValue {
                parameter: default.parameter.as_str().to_owned(),
                part: default.part,
                sources: self.environment_sources(site, &mut call_flows, &default.origins)?,
            });
        }
        let is_binding = self.need_node(&Need::Binding {
            package: site.package,
            binding: site.binding.into(),
        }) == site.node;
        let nothing = EnvironmentOrigins::default();
        let (returned, returned_members) = if is_binding {
            (&flows.returned, &flows.returned_members)
        } else {
            (&nothing, &nothing)
        };
        let returned = self.environment_sources(site, &mut call_flows, returned)?;
        let returned_members = self.environment_sources(site, &mut call_flows, returned_members)?;
        let dispatches = expression
            .calls
            .iter()
            .any(|call| call.callee == "UseMethod");
        if !dispatches
            && written.is_empty()
            && passed.is_empty()
            && defaults.is_empty()
            && returned.is_empty()
            && returned_members.is_empty()
        {
            return Ok(());
        }
        self.environments
            .lock()
            .functions
            .push(FunctionEnvironments {
                node: site.node,
                package: site.package,
                binding: site.binding.into(),
                formals: expression
                    .parameters
                    .iter()
                    .map(|parameter| parameter.as_str().to_owned())
                    .collect(),
                written,
                passed,
                defaults,
                returned,
                returned_members,
            });
        Ok(())
    }

    fn environment_sources(
        &self,
        site: ParsedSite<'_>,
        flows: &mut CallFlows<'_>,
        origins: &EnvironmentOrigins,
    ) -> Result<Sources> {
        let mut followed = Followed::of(origins, site.source);
        for producer in &origins.calls {
            followed.extend(&*self.follow(site, flows, producer)?);
        }
        Ok(Sources {
            known: followed.known,
            parameters: followed.parameters.into_iter().collect(),
            results: followed.results.into_iter().collect(),
        })
    }

    fn follow(
        &self,
        site: ParsedSite<'_>,
        flows: &mut CallFlows<'_>,
        first: &(CallId, ValuePart),
    ) -> Result<Rc<Followed>> {
        if let Some(followed) = flows.followed.get(first) {
            return Ok(Rc::clone(followed));
        }
        let mut followed = Followed::default();
        let mut seen = HashSet::new();
        let mut pending = vec![first.clone()];
        while let Some(producer) = pending.pop() {
            let Some(call) = flows.calls.get(&producer.0).copied() else {
                continue;
            };
            if !seen.insert(producer.clone()) {
                continue;
            }
            let (id, part) = producer;
            let target = self.call_target(
                site.source,
                site.package,
                site.image,
                site.lexical_environment,
                call,
            )?;
            if let Some(callee) = target {
                followed.results.insert((callee, part));
                continue;
            }
            if hides_its_function(call) {
                continue;
            }
            for pass in flows.passed.get(&id).into_iter().flatten() {
                if part == ValuePart::Member || pass.part == part {
                    followed.extend(&Followed::of(&pass.origins, site.source));
                    pending.extend(pass.origins.calls.iter().cloned());
                }
            }
        }
        let followed = Rc::new(followed);
        flows.followed.insert(first.clone(), Rc::clone(&followed));
        Ok(followed)
    }

    pub(super) fn settle_environments(&self) -> Result<()> {
        let mut model = std::mem::take(&mut *self.environments.lock());
        model.drop_unused_defaults(&self.invocations.lock());
        let methods = self.s3.lock().methods_run_by_callables();
        let reached = model.reached(&methods);
        let mut written = HashMap::<Frame, HashSet<Atom>>::new();
        for function in &model.functions {
            let callable = function.callable();
            for write in &function.written {
                let reach = reached.of(&callable, &write.sources);
                if !reach.frames.is_empty() {
                    let names = self.names_written(function, write);
                    for frame in reach.frames {
                        written.entry(frame).or_default().extend(names.clone());
                    }
                }
                if reach.is_global {
                    self.reflection
                        .lock()
                        .process_observations
                        .push(ProcessObservation {
                            node: function.node,
                            package: function.package,
                            binding: function.binding.clone(),
                            operation: write.operation.as_str().into(),
                            span: write.span.clone(),
                        });
                }
            }
        }
        written.retain(|_, names| !names.is_empty());
        if !self.invocations.lock().relies_on_local_values() {
            return Ok(());
        }
        let written = self.locals_in(written, &methods)?;
        self.invocations.lock().record_written_locals(written);
        Ok(())
    }

    fn names_written(&self, function: &FunctionEnvironments, write: &Write) -> HashSet<Atom> {
        let invocations = self.invocations.lock();
        write
            .names
            .iter()
            .flat_map(|name| match name {
                WrittenName::Constant(name) => HashSet::from([name.clone()]),
                WrittenName::Parameter(parameter) => invocations.texts_seen_passed(OwnFormal {
                    callable: function.callable(),
                    formals: function.formals.clone(),
                    formal: parameter.as_str().to_owned(),
                    source: write.span.source,
                }),
            })
            .collect()
    }

    fn locals_in(
        &self,
        written: HashMap<Frame, HashSet<Atom>>,
        methods: &HashMap<CallableId, Vec<CallableId>>,
    ) -> Result<WrittenLocals> {
        let mut locals = WrittenLocals::default();
        let mut by_callee = HashMap::<CallableId, HashSet<Atom>>::new();
        for (frame, names) in written {
            match frame {
                Frame::OwnOf(source) => locals.0.entry(source).or_default().extend(names),
                Frame::CallerOf(source) => {
                    let origin = self.parses.lock().sources().origin(&source).clone();
                    let Some(callable) = self.binding_of(&origin)? else {
                        continue;
                    };
                    let generics = methods
                        .iter()
                        .filter(|(_, methods)| methods.contains(&callable))
                        .map(|(generic, _)| generic.clone());
                    for callee in generics.chain([callable.clone()]) {
                        by_callee
                            .entry(callee)
                            .or_default()
                            .extend(names.iter().cloned());
                    }
                }
            }
        }
        for call in self.calls.lock().values() {
            let names = call
                .target()
                .and_then(callable_target)
                .and_then(|callee| by_callee.get(&callee));
            if let Some(names) = names {
                locals
                    .0
                    .entry(call.source)
                    .or_default()
                    .extend(names.iter().cloned());
            }
        }
        Ok(locals)
    }

    fn binding_of(&self, origin: &SourceOrigin) -> Result<Option<CallableId>> {
        let SourceKey::Binding(binding) = &origin.key else {
            return Ok(None);
        };
        Ok(self
            .packages
            .resolve(&origin.package)?
            .map(|package| CallableId {
                package,
                binding: binding.clone(),
            }))
    }
}

impl Sources {
    fn is_empty(&self) -> bool {
        self.known.is_empty() && self.parameters.is_empty() && self.results.is_empty()
    }
}
