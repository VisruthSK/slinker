use super::arguments::{MatchScope, match_arguments};
use super::invocation::InvocationModel;
use super::reflection::ProcessObservation;
use super::resolution::{BindingTarget, Resolution};
use super::s3::{CallableId, callable_target};
use super::state::{AnalyzerState, ParsedSite};
use crate::Result;
use crate::analysis::{Need, NodeId, RejectCode};
use crate::package::{Atom, PackageId, PackageName, PackageProvider};
use crate::syntax::{
    CallArgument, CallId, CallSite, CalledFunction, CalleeKind, CallerFrames, EnvironmentOrigins,
    FrameAccess, FunctionOrigin, ParsedExpression, PassedEnvironment, SourceId, SourceKey,
    SourceOrigin, Span, StaticArg, ValuePart,
};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

#[derive(Default)]
pub(super) struct EnvironmentModel {
    functions: Vec<FunctionEnvironments>,
    callers_of_values: BTreeSet<SourceId>,
}

struct UnidentifiedCalls {
    of_values: bool,
    of_externals: bool,
}

struct FunctionEnvironments {
    node: NodeId,
    package: PackageId,
    binding: String,
    formals: Vec<String>,
    written: Vec<Write>,
    handed: Vec<Sources>,
    passed: Vec<Pass>,
    defaults: Vec<DefaultValue>,
    returned: Sources,
    returned_members: Sources,
}

struct Write {
    operation: Atom,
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

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Frame {
    OwnOf(SourceId),
    CallerOf(SourceId),
    Any,
}

#[derive(Clone, Default)]
struct Reach {
    frames: BTreeSet<Frame>,
    is_global: bool,
}

impl Reach {
    fn of(origins: &EnvironmentOrigins, source: SourceId) -> Self {
        let caller = match origins.caller {
            CallerFrames::None => None,
            CallerFrames::Direct => Some(Frame::CallerOf(source)),
            CallerFrames::Any => Some(Frame::Any),
        };
        Self {
            frames: caller.into_iter().collect(),
            is_global: origins.is_global,
        }
    }

    fn include_own(&mut self, origins: &EnvironmentOrigins, source: SourceId) {
        if origins.is_own {
            self.frames.insert(Frame::OwnOf(source));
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

#[derive(Clone, Default)]
pub(super) struct ReachableFrames {
    every: bool,
    functions: HashSet<SourceOrigin>,
}

impl ReachableFrames {
    pub(super) fn access(&self, package: &PackageName, key: &SourceKey) -> FrameAccess {
        let is_reachable = self.every
            || self.functions.contains(&SourceOrigin {
                package: package.clone(),
                key: key.clone(),
            });
        if is_reachable {
            FrameAccess::UnknownCode
        } else {
            FrameAccess::OwnCode
        }
    }

    pub(super) fn absorb(&mut self, other: Self) -> bool {
        let known = self.functions.len();
        self.functions.extend(other.functions);
        let widened = !self.every && (other.every || self.functions.len() > known);
        self.every |= other.every;
        widened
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

fn applies_an_unknown_function(call: &CallSite) -> bool {
    let applied = call
        .arguments
        .iter()
        .find(|argument| argument.name.as_deref() == Some("FUN"))
        .or_else(|| {
            call.arguments
                .get(1)
                .filter(|argument| argument.name.is_none())
        });
    applied.is_none_or(|argument| {
        argument.functions.is_none() && !matches!(argument.value, Some(StaticArg::String(_)))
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
                span: write.span.in_source(site.source),
                sources: self.environment_sources(site, &mut call_flows, &write.origins)?,
            });
        }
        let mut handed = Vec::new();
        for origins in &flows.handed {
            let mut sources = self.environment_sources(site, &mut call_flows, origins)?;
            sources.known.include_own(origins, site.source);
            handed.push(sources);
        }
        if flows.reads_own_variables {
            let calls = self.unidentified_calls(site, expression)?;
            if calls.of_externals {
                let mut sources = Sources::default();
                sources.known.frames.insert(Frame::OwnOf(site.source));
                handed.push(sources);
            }
            if calls.of_values {
                self.environments
                    .lock()
                    .callers_of_values
                    .insert(site.source);
            }
        }
        let mut passed = Vec::new();
        for pass in &flows.passed {
            let Some(call) = call_flows.calls.get(&pass.call).copied() else {
                continue;
            };
            if !self.guards_active(site, &call.guards, &call.span.in_source(site.source))? {
                continue;
            }
            let mut sources = self.environment_sources(site, &mut call_flows, &pass.origins)?;
            sources.known.include_own(&pass.origins, site.source);
            let fact = self.resolved_call(
                site.source,
                site.package,
                site.image,
                site.lexical_environment,
                call,
            )?;
            let Some(callee) = fact.target().and_then(callable_target) else {
                if fact.target().is_some() || hides_its_function(call) {
                    handed.push(sources);
                }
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
            && handed.is_empty()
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
                handed,
                passed,
                defaults,
                returned,
                returned_members,
            });
        Ok(())
    }

    fn unidentified_calls(
        &self,
        site: ParsedSite<'_>,
        expression: &ParsedExpression,
    ) -> Result<UnidentifiedCalls> {
        let mut found = UnidentifiedCalls {
            of_values: expression.environments.runs_a_computed_function,
            of_externals: false,
        };
        for call in &expression.calls {
            if !self.guards_active(site, &call.guards, &call.span.in_source(site.source))? {
                continue;
            }
            let fact = self.resolved_call(
                site.source,
                site.package,
                site.image,
                site.lexical_environment,
                call,
            )?;
            match fact.target() {
                Some(Resolution::Static(BindingTarget::External { package, binding })) => {
                    found.of_externals |= !self.packages.is_platform(*package)
                        && self.external_may_observe_caller(*package, binding)?;
                }
                Some(Resolution::OpenDynamic(_)) => found.of_values = true,
                Some(Resolution::Static(BindingTarget::Base)) if call.callee == "forceAndCall" => {
                    found.of_values |= applies_an_unknown_function(call);
                }
                _ => found.of_values |= hides_its_function(call),
            }
        }
        Ok(found)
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
                    followed.known.include_own(&pass.origins, site.source);
                    followed.extend(&Followed::of(&pass.origins, site.source));
                    pending.extend(pass.origins.calls.iter().cloned());
                }
            }
        }
        let followed = Rc::new(followed);
        flows.followed.insert(first.clone(), Rc::clone(&followed));
        Ok(followed)
    }

    pub(super) fn frames_reached_by_unknown_code(&self) -> Result<ReachableFrames> {
        let mut model = self.environments.lock();
        model.drop_unused_defaults(&self.invocations.lock());
        let methods = self.s3.lock().methods_run_by_callables();
        let reached = model.reached(&methods);
        let mut frames = BTreeSet::new();
        for function in &model.functions {
            let callable = function.callable();
            for sources in &function.handed {
                frames.extend(reached.of(&callable, sources).frames);
            }
        }
        for generic in methods.keys() {
            for part in [ValuePart::Whole, ValuePart::Member] {
                frames.extend(reached.received(generic, part).frames);
            }
        }
        drop(model);
        self.functions_owning(&frames)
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

    fn functions_owning(&self, frames: &BTreeSet<Frame>) -> Result<ReachableFrames> {
        let mut reachable = ReachableFrames::default();
        if frames.is_empty() {
            return Ok(reachable);
        }
        let generics = self.possible_generics()?;
        let parses = self.parses.lock();
        let sources = parses.sources();
        let invocations = self.invocations.lock();
        let dependencies = self.dependencies.lock();
        let mut called = HashSet::new();
        let mut called_nodes = HashSet::new();
        let mut known_nodes = HashSet::new();
        let mut may_be_called_as_a_value = false;
        for frame in frames {
            let source = match frame {
                Frame::OwnOf(source) => source,
                Frame::CallerOf(source) => {
                    match self.binding_of(sources.origin(source))? {
                        Some(callable) if !self.may_be_method(&callable, &generics)? => {
                            let is_open = invocations.coverage(&callable).open();
                            reachable.every |=
                                is_open && dependencies.registers_methods_while_running();
                            may_be_called_as_a_value |= is_open;
                            let node = self.need_node(&Need::Binding {
                                package: callable.package,
                                binding: callable.binding.clone(),
                            });
                            if !is_open {
                                known_nodes.insert(node);
                            }
                            called_nodes.insert(node);
                            called.insert(callable);
                        }
                        _ => reachable.every = true,
                    }
                    source
                }
                Frame::Any => {
                    reachable.every = true;
                    continue;
                }
            };
            reachable.functions.insert(sources.origin(source).clone());
        }
        if may_be_called_as_a_value {
            for source in &self.environments.lock().callers_of_values {
                reachable.functions.insert(sources.origin(source).clone());
            }
        }
        for call in self.calls.lock().values() {
            let is_caller = call
                .target()
                .and_then(callable_target)
                .is_some_and(|callable| called.contains(&callable));
            if is_caller {
                reachable
                    .functions
                    .insert(sources.origin(&call.source).clone());
            }
        }
        let users = dependencies.users(&called_nodes);
        let mut owners = HashSet::new();
        for (package, key) in parses.keys() {
            let node = self.source_node(*package, key);
            owners.insert(node);
            if users.contains(&node) {
                reachable.functions.insert(SourceOrigin {
                    package: self.packages.name(*package),
                    key: key.clone(),
                });
            }
        }
        reachable.every |= !dependencies.users(&known_nodes).is_subset(&owners);
        Ok(reachable)
    }

    pub(super) fn settle_environment_writes(&self) {
        let mut model = std::mem::take(&mut *self.environments.lock());
        model.drop_unused_defaults(&self.invocations.lock());
        let methods = self.s3.lock().methods_run_by_callables();
        let reached = model.reached(&methods);
        for function in &model.functions {
            let callable = function.callable();
            for write in &function.written {
                let reach = reached.of(&callable, &write.sources);
                let is_reported = !write.sources.known.frames.is_empty();
                if !reach.frames.is_empty() && !is_reported {
                    self.diagnostic(
                        function.node,
                        function.package,
                        Some(&function.binding),
                        RejectCode::SemanticAmbiguity,
                        format!("`{}` changes its caller's variables", write.operation),
                        Some(write.span.clone()),
                    );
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
    }
}

impl Sources {
    fn is_empty(&self) -> bool {
        self.known.is_empty() && self.parameters.is_empty() && self.results.is_empty()
    }
}
