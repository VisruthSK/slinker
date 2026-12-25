use super::arguments::{MatchScope, match_arguments};
use super::invocation::InvocationModel;
use super::reflection::ProcessObservation;
use super::s3::{CallableId, callable_target};
use super::state::{AnalyzerState, ParsedSite};
use crate::Result;
use crate::analysis::{Need, NodeId, RejectCode};
use crate::package::{Atom, PackageId, PackageProvider};
use crate::syntax::{
    CallArgument, CallId, CallSite, CalledFunction, CalleeKind, EnvironmentOrigins, FunctionOrigin,
    ParsedExpression, PassedEnvironment, Span, StaticArg, ValuePart,
};
use std::collections::{HashMap, HashSet};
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
    kind: WriteKind,
    operation: Atom,
    span: Span,
    sources: Sources,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WriteKind {
    Performed,
    LeftToAnUnidentifiedFunction,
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

struct Sources {
    known: Reach,
    parameters: Vec<(Atom, ValuePart)>,
    results: Vec<(CallableId, ValuePart)>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Reach {
    is_frame: bool,
    is_global: bool,
}

impl Reach {
    fn or(self, other: Self) -> Self {
        Self {
            is_frame: self.is_frame || other.is_frame,
            is_global: self.is_global || other.is_global,
        }
    }

    fn is_empty(self) -> bool {
        self == Self::default()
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
        parameters
            .chain(results)
            .fold(sources.known, |reach, other| reach.or(*other))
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
            let received = self
                .parameters
                .iter()
                .filter(|((callable, _, received), _)| callable == generic && *received == part)
                .fold(Reach::default(), |reach, (_, other)| reach.or(*other));
            let mut returned = Reach::default();
            for method in methods {
                returned = returned.or(self
                    .results
                    .get(&(method.clone(), part))
                    .copied()
                    .unwrap_or_default());
                for function in by_callable.get(method).into_iter().flatten() {
                    for formal in &function.formals {
                        let parameter = (method.clone(), formal.clone(), part);
                        changed |= widen(&mut self.parameters, parameter, received);
                    }
                }
            }
            changed |= widen(&mut self.results, (generic.clone(), part), returned);
        }
        changed
    }
}

fn widen<K: Eq + std::hash::Hash>(reached: &mut HashMap<K, Reach>, key: K, reach: Reach) -> bool {
    if reach.is_empty() {
        return false;
    }
    let entry = reached.entry(key).or_default();
    let widened = entry.or(reach);
    let changed = *entry != widened;
    *entry = widened;
    changed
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
                    changed |= widen(&mut reached.results, (callable.clone(), part), returned);
                }
                for default in &function.defaults {
                    let reach = reached.of(&callable, &default.sources);
                    let parameter = (callable.clone(), default.parameter.clone(), default.part);
                    changed |= widen(&mut reached.parameters, parameter, reach);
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
                                reach,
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
        self.known = self.known.or(other.known);
        self.parameters.extend(other.parameters.iter().cloned());
        self.results.extend(other.results.iter().cloned());
    }
}

impl From<&EnvironmentOrigins> for Followed {
    fn from(origins: &EnvironmentOrigins) -> Self {
        Self {
            known: Reach {
                is_frame: origins.is_caller,
                is_global: origins.is_global,
            },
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
                kind: WriteKind::Performed,
                operation: write.operation.clone(),
                span: write.span.in_source(site.source),
                sources: self.environment_sources(site, &mut call_flows, &write.origins)?,
            });
        }
        for handed in &flows.handed {
            let mut sources = self.environment_sources(site, &mut call_flows, &handed.origins)?;
            sources.known.is_frame |= handed.origins.is_own;
            written.push(Write {
                kind: WriteKind::LeftToAnUnidentifiedFunction,
                operation: handed.function.clone(),
                span: handed.span.in_source(site.source),
                sources,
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
            let mut sources = self.environment_sources(site, &mut call_flows, &pass.origins)?;
            sources.known.is_frame |= pass.origins.is_own;
            let fact = self.resolved_call(
                site.source,
                site.package,
                site.image,
                site.lexical_environment,
                call,
            )?;
            let Some(callee) = fact.target().and_then(callable_target) else {
                if fact.base() || hides_its_function(call) {
                    written.push(Write {
                        kind: WriteKind::LeftToAnUnidentifiedFunction,
                        operation: call.callee.clone(),
                        span: call.span.in_source(site.source),
                        sources,
                    });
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
        let mut followed = Followed::from(origins);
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
                    followed.known.is_frame |= pass.origins.is_own;
                    followed.extend(&Followed::from(&pass.origins));
                    pending.extend(pass.origins.calls.iter().cloned());
                }
            }
        }
        let followed = Rc::new(followed);
        flows.followed.insert(first.clone(), Rc::clone(&followed));
        Ok(followed)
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
                let is_reported =
                    write.kind == WriteKind::Performed && write.sources.known.is_frame;
                if reach.is_frame && !is_reported {
                    let message = match write.kind {
                        WriteKind::Performed => {
                            format!("`{}` changes its caller's variables", write.operation)
                        }
                        WriteKind::LeftToAnUnidentifiedFunction => format!(
                            "`{}` hands a function's variables to a function slinker cannot identify, which can change them",
                            write.operation
                        ),
                    };
                    self.diagnostic(
                        function.node,
                        function.package,
                        Some(&function.binding),
                        RejectCode::SemanticAmbiguity,
                        message,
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
