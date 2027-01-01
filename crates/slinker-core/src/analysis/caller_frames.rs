use super::arguments::{matched_arg_index, matched_function_formals};
use super::diagnostic::RejectCode;
use super::s4::FunctionUse;
use super::state::AnalyzerState;
use crate::Result;
use crate::package::{
    Atom, BindingName, EnvironmentLabel, ImportSpec, ObjectImage, PackageId, PackageImage,
    PackageProvider,
};
use crate::syntax::{
    CallSite, CalledFunction, CalleeKind, FunctionOrigin, OakParser, ParsedExpression, ParsedRFile,
    QualifiedCall, SourceId, SourceKey, Sources, Span, StaticArg,
};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

const FARTHEST_COUNTED_FRAME: i64 = 32;
const FRAME_READERS: &[&str] = &[
    "parent.frame",
    "eval.parent",
    "match.fun",
    "sys.frame",
    "sys.frames",
    "sys.function",
    "dynGet",
];
const CALL_READERS: &[&str] = &["sys.call", "sys.calls", "match.call", "UseMethod"];
const OWN_CALL_READERS: &[&str] = &["sys.call", "match.call", "standardGeneric"];
const ARGUMENT_READERS: &[&str] = &["...", "substitute", "environment", "parent.frame"];

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Function {
    package: PackageId,
    installed: BindingName,
    private: Option<(EnvironmentLabel, BindingName)>,
}

impl Function {
    pub(super) fn installed(package: PackageId, binding: &str) -> Self {
        Self {
            package,
            installed: binding.into(),
            private: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Distance {
    #[default]
    OwnFrame,
    Above(i64),
    Anywhere,
}

impl Distance {
    fn of(frames: i64) -> Self {
        match frames {
            ..=0 => Self::OwnFrame,
            1..=FARTHEST_COUNTED_FRAME => Self::Above(frames),
            _ => Self::Anywhere,
        }
    }

    fn seen_from_caller(self) -> Self {
        match self {
            Self::Above(frames) => Self::of(frames - 1),
            other => other,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum FrameCount {
    Exactly(i64),
    Argument { formal: Atom, plus: i64 },
    Unknown,
}

impl FrameCount {
    fn written(text: &str) -> Self {
        let mut total = 0;
        let mut formal = None;
        for term in text.split('+').map(str::trim) {
            if let Ok(count) = term.strip_suffix('L').unwrap_or(term).parse::<u16>() {
                total += i64::from(count);
            } else if formal.is_none() && is_plain_name(term) {
                formal = Some(Atom::from(term));
            } else {
                return Self::Unknown;
            }
        }
        match formal {
            Some(formal) => Self::Argument {
                formal,
                plus: total,
            },
            None => Self::Exactly(total),
        }
    }

    fn plus(self, more: i64) -> Self {
        match self {
            Self::Exactly(count) => Self::Exactly(count + more),
            Self::Argument { formal, plus } => Self::Argument {
                formal,
                plus: plus + more,
            },
            Self::Unknown => Self::Unknown,
        }
    }
}

fn is_plain_name(text: &str) -> bool {
    text.starts_with(|first: char| first.is_ascii_alphabetic())
        && text
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '.' | '_'))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CountedArgument {
    formal: Atom,
    plus: i64,
    default: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct FrameReach {
    formals: Vec<Atom>,
    distance: Distance,
    counted: Option<CountedArgument>,
    reads_calls_above: bool,
}

impl FrameReach {
    fn unknown() -> Self {
        Self {
            distance: Distance::Anywhere,
            reads_calls_above: true,
            ..Self::default()
        }
    }

    fn add(&mut self, count: FrameCount, function: &FunctionFacts) {
        match count {
            FrameCount::Exactly(frames) => self.extend(Distance::of(frames)),
            FrameCount::Argument { formal, plus }
                if plus <= FARTHEST_COUNTED_FRAME
                    && function.unchanged.contains(&formal)
                    && self
                        .counted
                        .as_ref()
                        .is_none_or(|counted| counted.formal == formal) =>
            {
                let plus = self
                    .counted
                    .as_ref()
                    .map_or(plus, |counted| counted.plus.max(plus));
                self.counted = Some(CountedArgument {
                    default: function.counts.get(&formal).copied(),
                    formal,
                    plus,
                });
            }
            FrameCount::Argument { .. } | FrameCount::Unknown => self.extend(Distance::Anywhere),
        }
    }

    fn extend(&mut self, distance: Distance) {
        self.distance = self.distance.max(distance);
    }

    fn passed_around(&self) -> Distance {
        if self.counted.is_some() {
            Distance::Anywhere
        } else {
            self.distance
        }
    }

    fn may_read_the_calling_function(&self) -> bool {
        self.reads_calls_above || self.passed_around() > Distance::OwnFrame
    }

    fn observes_caller(&self) -> bool {
        self.distance > Distance::OwnFrame
            || self.counted.as_ref().is_some_and(|counted| {
                counted
                    .default
                    .is_none_or(|default| default + counted.plus > 0)
            })
    }
}

#[derive(Debug)]
enum FrameUse {
    Parent(FrameCount),
    Anywhere,
    CallsAbove,
    Call {
        function: Function,
        arguments: CallSite,
        counts: Vec<FrameCount>,
    },
    Dispatch(Function),
    Value(Function),
}

#[derive(Debug, Default)]
struct FunctionFacts {
    formals: Vec<Atom>,
    unchanged: HashSet<Atom>,
    counts: HashMap<Atom, i64>,
    uses: Vec<FrameUse>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CallTarget {
    Kept,
    Replaced,
}

type Provided = (PackageId, BindingName);

#[derive(Default)]
pub(super) struct FrameUses {
    uses: Vec<(PackageId, FunctionUse)>,
    calls: HashMap<(SourceId, usize, Provided), CallTarget>,
}

impl FrameUses {
    pub(super) fn record_call(&mut self, span: &Span, provided: Provided, target: CallTarget) {
        self.calls
            .insert((span.source, span.start, provided), target);
    }

    fn call_of(&self, span: Option<&Span>, provided: Provided) -> Option<CallTarget> {
        let span = span?;
        self.calls
            .get(&(span.source, span.start, provided))
            .copied()
    }
}

pub(super) enum Found {
    Function(Function),
    Base,
}

impl<P: PackageProvider> AnalyzerState<P> {
    pub(super) fn observe_frame_use(&self, provider: PackageId, function_use: FunctionUse) {
        if !self.is_root(function_use.package) && !self.packages.is_platform(provider) {
            self.frame_uses.lock().uses.push((provider, function_use));
        }
    }

    pub(super) fn finalize_external_callers(&self) -> Result<()> {
        let external = self.external.lock().clone();
        let loaded = self.with_imports(external, |package| !self.packages.is_platform(package))?;
        *self.method_providers.lock() = loaded
            .into_iter()
            .filter(|package| !self.packages.is_platform(*package))
            .collect();
        self.external_frame_reach.lock().clear();
        let FrameUses { uses, calls } = std::mem::take(&mut *self.frame_uses.lock());
        let calls = FrameUses {
            uses: Vec::new(),
            calls,
        };
        for (provider, used) in uses {
            let name = self.packages.name(provider);
            let message = match &used.function {
                None => format!(
                    "uses the namespace of External `{name}` in a way that may call a function that observes its caller frame"
                ),
                Some(function) => {
                    let called = calls.call_of(used.span.as_ref(), (provider, function.clone()));
                    let reach = self.frame_reach(provider, function)?;
                    match called {
                        Some(CallTarget::Replaced) => continue,
                        Some(CallTarget::Kept) if reach.observes_caller() => format!(
                            "External `{name}::{function}` may observe its caller frame, whose Linked bindings are not preserved by this call contract"
                        ),
                        None if reach.passed_around() > Distance::OwnFrame => format!(
                            "External `{name}::{function}` may observe its caller frame when it is used as a value, and slinker does not know its caller"
                        ),
                        _ => continue,
                    }
                }
            };
            self.diagnostic(
                used.node,
                used.package,
                used.binding.as_deref(),
                RejectCode::DynamicLookup,
                message,
                used.span,
            );
        }
        Ok(())
    }

    pub(super) fn external_may_observe_caller(
        &self,
        external: PackageId,
        binding: &str,
    ) -> Result<bool> {
        Ok(self.frame_reach(external, binding)?.observes_caller())
    }

    fn frame_reach(&self, external: PackageId, binding: &str) -> Result<FrameReach> {
        let index = self.packages.index(external)?;
        let provided = index
            .exports
            .get(binding)
            .map_or(binding, |name| name.as_str());
        let entry = match self.namespace_function(external, provided)? {
            Some(Found::Function(function)) => function,
            Some(Found::Base) if !FRAME_READERS.contains(&provided) => {
                return Ok(FrameReach::default());
            }
            None if self
                .loaded(external)?
                .native_bindings
                .sole_component(provided)
                .is_some() =>
            {
                return Ok(FrameReach::default());
            }
            Some(Found::Base) | None => return Ok(FrameReach::unknown()),
        };
        self.function_reach(&entry)
    }

    pub(super) fn may_capture_its_call(&self, function: &Function) -> Result<bool> {
        self.may_read_itself(function, OWN_CALL_READERS)
    }

    pub(super) fn may_capture_its_arguments(&self, function: &Function) -> Result<bool> {
        Ok(self.may_read_itself(function, ARGUMENT_READERS)?
            || self.may_capture_its_call(function)?)
    }

    fn may_read_itself(&self, function: &Function, readers: &[&str]) -> Result<bool> {
        let image = self
            .packages
            .binding_image(function.package, &function.installed)?;
        let Some(object) = object(&image, function) else {
            return Ok(true);
        };
        let Some(closure) = &object.closure else {
            return Ok(false);
        };
        if names_in(&closure.source).any(|name| readers.contains(&name)) {
            return Ok(true);
        }
        for used in self.function_facts(function)?.uses {
            let reads = match used {
                FrameUse::Parent(_) => false,
                FrameUse::Anywhere | FrameUse::CallsAbove => true,
                FrameUse::Call { function, .. }
                | FrameUse::Dispatch(function)
                | FrameUse::Value(function) => self
                    .function_reach(&function)?
                    .may_read_the_calling_function(),
            };
            if reads {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn function_reach(&self, entry: &Function) -> Result<FrameReach> {
        if let Some(reach) = self.external_frame_reach.lock().get(entry) {
            return Ok(reach.clone());
        }
        let mut facts = HashMap::new();
        let mut waiting = vec![entry.clone()];
        let mut reaches = self.external_frame_reach.lock().clone();
        while let Some(function) = waiting.pop() {
            if facts.contains_key(&function) || reaches.contains_key(&function) {
                continue;
            }
            let found = self.function_facts(&function)?;
            waiting.extend(found.uses.iter().filter_map(|used| match used {
                FrameUse::Call { function, .. }
                | FrameUse::Dispatch(function)
                | FrameUse::Value(function) => Some(function.clone()),
                FrameUse::Parent(_) | FrameUse::Anywhere | FrameUse::CallsAbove => None,
            }));
            facts.insert(function, found);
        }
        loop {
            let mut changed = false;
            for (function, found) in &facts {
                let before = reaches
                    .get(function)
                    .cloned()
                    .unwrap_or_else(|| FrameReach {
                        formals: found.formals.clone(),
                        ..FrameReach::default()
                    });
                let after = reach_of(found, before.clone(), &reaches);
                if after != before {
                    changed = true;
                    reaches.insert(function.clone(), after);
                }
            }
            if !changed {
                break;
            }
        }
        for function in facts.into_keys() {
            reaches.entry(function).or_default();
        }
        let reach = reaches[entry].clone();
        self.external_frame_reach.lock().extend(reaches);
        Ok(reach)
    }

    fn function_facts(&self, function: &Function) -> Result<FunctionFacts> {
        let image = self
            .packages
            .binding_image(function.package, &function.installed)?;
        let Some(closure) = object(&image, function).and_then(|object| object.closure.as_ref())
        else {
            return Ok(FunctionFacts::default());
        };
        let mut sources = Sources::default();
        let source = sources.add(
            self.packages.name(function.package),
            SourceKey::Binding(function.installed.clone()),
            closure.source.clone(),
        );
        let Ok(parsed) = OakParser.parse_binding(source, &closure.source) else {
            return Ok(FunctionFacts {
                uses: vec![FrameUse::Anywhere],
                ..FunctionFacts::default()
            });
        };
        let unchanged = || {
            parsed
                .expressions
                .iter()
                .flat_map(|expression| &expression.unchanged_parameters)
        };
        let mut facts = FunctionFacts {
            unchanged: unchanged()
                .map(|parameter| parameter.name.clone())
                .collect(),
            formals: parsed
                .expressions
                .iter()
                .flat_map(|expression| expression.parameters.iter().cloned())
                .collect(),
            counts: unchanged()
                .filter_map(|parameter| {
                    Some((
                        parameter.name.clone(),
                        i64::from(parameter.counted_default?),
                    ))
                })
                .collect(),
            uses: Vec::new(),
        };
        let place = Place {
            function,
            image: &image,
            environment: &closure.environment,
        };
        self.add_calls(&place, &parsed, &closure.source, &mut facts.uses)?;
        self.add_values(&place, &parsed, &mut facts.uses)?;
        if parsed.expressions.iter().any(calls_an_unknown_function) {
            facts.uses.push(FrameUse::CallsAbove);
        }
        Ok(facts)
    }

    fn add_calls(
        &self,
        place: &Place<'_>,
        parsed: &ParsedRFile,
        text: &str,
        uses: &mut Vec<FrameUse>,
    ) -> Result<()> {
        for call in parsed
            .expressions
            .iter()
            .flat_map(|expression| &expression.calls)
            .filter(|call| call.callee_kind != CalleeKind::DefinitelyLexical)
        {
            let found = match &call.qualification {
                Some(QualifiedCall::Exported(package)) => {
                    self.exported_function(package, &call.callee)?
                }
                Some(QualifiedCall::Internal(package)) => {
                    self.internal_function(package, &call.callee)?
                }
                None => self.visible_function(place, &call.callee)?,
            };
            let count = |argument: usize| {
                call.arg_span(argument)
                    .and_then(|span| text.get(span.start..span.end))
                    .map_or(FrameCount::Unknown, FrameCount::written)
            };
            match found {
                Some(Found::Function(function)) => uses.push(FrameUse::Call {
                    function,
                    counts: (0..call.arg_count()).map(count).collect(),
                    arguments: call.clone(),
                }),
                Some(Found::Base) => {
                    let counted = |formals: &[&str]| {
                        matched_arg_index(call, formals, "n").map_or(
                            if call.passes_dots() {
                                FrameCount::Unknown
                            } else {
                                FrameCount::Exactly(1)
                            },
                            count,
                        )
                    };
                    match call.callee.as_str() {
                        "parent.frame" => uses.push(FrameUse::Parent(counted(&["n"]))),
                        "eval.parent" => uses.push(FrameUse::Parent(counted(&["expr", "n"]))),
                        "match.fun" => uses.push(FrameUse::Parent(FrameCount::Exactly(1))),
                        "sys.function" if call.arg_count() == 0 => {
                            uses.push(FrameUse::Parent(FrameCount::Exactly(1)));
                        }
                        "sys.frame" | "sys.frames" | "sys.function"
                            if parsed.only_describes_errors(call.span) => {}
                        "sys.frame" | "sys.frames" | "sys.function" | "dynGet" => {
                            uses.push(FrameUse::Anywhere);
                        }
                        "sys.call" if call.arg_count() > 0 => uses.push(FrameUse::CallsAbove),
                        "sys.calls" => uses.push(FrameUse::CallsAbove),
                        "match.call" if reads_a_given_call(call) => {
                            uses.push(FrameUse::CallsAbove);
                        }
                        "UseMethod" => {
                            uses.push(FrameUse::CallsAbove);
                            let generic = match call.static_arg(0) {
                                Some(StaticArg::String(generic)) => generic.as_str(),
                                _ => place.function.installed.as_str(),
                            };
                            uses.extend(self.methods_of(place, generic)?);
                        }
                        _ => {}
                    }
                }
                None => {}
            }
        }
        Ok(())
    }

    fn add_values(
        &self,
        place: &Place<'_>,
        parsed: &ParsedRFile,
        uses: &mut Vec<FrameUse>,
    ) -> Result<()> {
        for expression in &parsed.expressions {
            let is_callee = |name: &str, start: usize| {
                expression
                    .calls
                    .starting_at(start)
                    .any(|call| call.callee == name)
            };
            let mut found = Vec::new();
            for reference in &expression.references {
                if !is_callee(&reference.name, reference.span.start) {
                    found.push((
                        reference.name.clone(),
                        self.visible_function(place, &reference.name)?,
                    ));
                }
            }
            for reference in &expression.package_refs {
                if !is_callee(&reference.symbol, reference.span.start) {
                    let function = if reference.internal {
                        self.internal_function(&reference.package, &reference.symbol)?
                    } else {
                        self.exported_function(&reference.package, &reference.symbol)?
                    };
                    found.push((reference.symbol.clone(), function));
                }
            }
            uses.extend(found.into_iter().filter_map(|(name, found)| {
                match found? {
                    Found::Function(function) => Some(FrameUse::Value(function)),
                    Found::Base if FRAME_READERS.contains(&name.as_str()) => {
                        Some(FrameUse::Anywhere)
                    }
                    Found::Base => CALL_READERS
                        .contains(&name.as_str())
                        .then_some(FrameUse::CallsAbove),
                }
            }));
        }
        Ok(())
    }

    fn methods_of(&self, place: &Place<'_>, generic: &str) -> Result<Vec<FrameUse>> {
        let own = place.function.package;
        let owner = self.packages.name(own);
        let mut methods = self
            .packages
            .index(own)?
            .binding_names
            .iter()
            .filter(|name| {
                name.strip_prefix(generic)
                    .is_some_and(|class| class.starts_with('.'))
            })
            .map(|name| Function::installed(own, name))
            .collect::<Vec<_>>();
        let mut providers = self.method_providers.lock().clone();
        providers.insert(own);
        for provider in providers {
            for registration in &self.packages.index(provider)?.s3 {
                let answers = registration.generic.name == *generic
                    && registration
                        .generic
                        .package
                        .as_ref()
                        .is_none_or(|package| *package == owner);
                if answers {
                    methods.extend(
                        match self.namespace_function(provider, &registration.method)? {
                            Some(Found::Function(method)) => Some(method),
                            Some(Found::Base) | None => None,
                        },
                    );
                }
            }
        }
        Ok(methods.into_iter().map(FrameUse::Dispatch).collect())
    }

    fn visible_function(&self, place: &Place<'_>, name: &str) -> Result<Option<Found>> {
        let mut environment = place.environment;
        let mut passed = HashSet::new();
        while let Some(private) = place.image.private_environment(environment) {
            if !passed.insert(environment) {
                return Ok(None);
            }
            if private.bindings.contains_key(name) {
                return Ok(Some(Found::Function(Function {
                    private: Some((environment.clone(), name.into())),
                    ..place.function.clone()
                })));
            }
            environment = &private.parent;
        }
        match environment {
            EnvironmentLabel::Namespace(package) => self.internal_function(package, name),
            EnvironmentLabel::Base => Ok(self.base_function(name)),
            _ => Ok(None),
        }
    }

    pub(super) fn exported_function(&self, package: &str, name: &str) -> Result<Option<Found>> {
        let Some(id) = self.packages.resolve(package)? else {
            return Ok(None);
        };
        if package == "base" {
            return Ok(self.base_function(name));
        }
        let index = self.packages.index(id)?;
        match index.exports.get(name) {
            Some(binding) => self.namespace_function(id, binding),
            None => Ok(None),
        }
    }

    pub(super) fn internal_function(&self, package: &str, name: &str) -> Result<Option<Found>> {
        if package == "base" {
            return Ok(self.base_function(name));
        }
        match self.packages.resolve(package)? {
            Some(id) => self.namespace_function(id, name),
            None => Ok(None),
        }
    }

    fn namespace_function(&self, package: PackageId, name: &str) -> Result<Option<Found>> {
        let mut current = (package, BindingName::from(name));
        let mut passed = HashSet::new();
        while passed.insert(current.clone()) {
            let (package, name) = &current;
            let index = self.packages.index(*package)?;
            if index.binding_names.contains(name) {
                return Ok(Some(Found::Function(Function::installed(*package, name))));
            }
            let mut supplied = None;
            for import in &index.imports {
                let (provider, remote) = match import {
                    ImportSpec::From { package, bindings } => {
                        let Some(binding) = bindings.iter().find(|binding| binding.local == *name)
                        else {
                            continue;
                        };
                        (package, binding.remote.clone())
                    }
                    ImportSpec::All { package, except } if !except.contains(name) => {
                        (package, name.clone())
                    }
                    ImportSpec::All { .. } => continue,
                };
                if provider.as_str() == "base" {
                    continue;
                }
                let Some(provider) = self.packages.resolve(provider)? else {
                    continue;
                };
                if let Some(binding) = self.packages.index(provider)?.exports.get(remote.as_str()) {
                    supplied = Some((provider, binding.clone()));
                }
            }
            match supplied {
                Some(next) => current = next,
                None => return Ok(self.base_function(name)),
            }
        }
        Ok(None)
    }

    fn base_function(&self, name: &str) -> Option<Found> {
        self.packages.is_base_binding(name).then_some(Found::Base)
    }
}

fn calls_an_unknown_function(expression: &ParsedExpression) -> bool {
    !expression.member_calls.is_empty()
        || expression.calls.iter().any(|call| {
            let calls_a_local = call.callee_kind != CalleeKind::DefinitelyExternal
                && !call.callee_functions.as_deref().is_some_and(|functions| {
                    functions.iter().all(|function| {
                        matches!(function, CalledFunction::Written(FunctionOrigin::Literal))
                    })
                });
            calls_a_local || applies_a_local(call, &expression.parameters)
        })
}

fn applies_a_local(call: &CallSite, parameters: &[Atom]) -> bool {
    let (formals, function): (&[&str], _) = match call.callee.as_str() {
        "do.call" => (&["what", "args", "quote", "envir"], "what"),
        "match.fun" => (&["FUN", "descend"], "FUN"),
        callee => match matched_function_formals(callee) {
            Some(formals) => formals,
            None => return false,
        },
    };
    let Some(argument) = matched_arg_index(call, formals, function) else {
        return true;
    };
    let argument = &call.arguments[argument];
    match &argument.value {
        Some(StaticArg::Symbol(name)) => argument.binding.is_some() || parameters.contains(name),
        Some(_) => false,
        None => !argument.is_function_literal,
    }
}

fn reads_a_given_call(call: &CallSite) -> bool {
    call.passes_dots()
        || ["definition", "call"].iter().any(|formal| {
            matched_arg_index(
                call,
                &["definition", "call", "expand.dots", "envir"],
                formal,
            )
            .is_some()
        })
}

fn names_in(source: &str) -> impl Iterator<Item = &str> {
    source.split(|character: char| {
        !character.is_alphanumeric() && character != '.' && character != '_'
    })
}

struct Place<'a> {
    function: &'a Function,
    image: &'a Arc<PackageImage>,
    environment: &'a EnvironmentLabel,
}

fn object<'a>(image: &'a PackageImage, function: &Function) -> Option<&'a ObjectImage> {
    match &function.private {
        Some((environment, name)) => image
            .private_binding(environment, name)
            .map(|binding| &binding.object),
        None => image
            .binding(&function.installed)
            .map(|binding| &binding.object),
    }
}

fn reach_of(
    function: &FunctionFacts,
    mut reach: FrameReach,
    reaches: &HashMap<Function, FrameReach>,
) -> FrameReach {
    for used in &function.uses {
        match used {
            FrameUse::Parent(count) => reach.add(count.clone(), function),
            FrameUse::Anywhere => reach.extend(Distance::Anywhere),
            FrameUse::CallsAbove => reach.reads_calls_above = true,
            FrameUse::Dispatch(method) => {
                if let Some(method) = reaches.get(method) {
                    reach.extend(method.passed_around());
                    reach.reads_calls_above |= method.reads_calls_above;
                }
            }
            FrameUse::Value(value) => {
                if let Some(value) = reaches.get(value) {
                    reach.extend(value.passed_around());
                    reach.reads_calls_above |= value.reads_calls_above;
                }
            }
            FrameUse::Call {
                function: callee,
                arguments,
                counts,
            } => {
                let Some(callee) = reaches.get(callee) else {
                    continue;
                };
                reach.extend(callee.distance.seen_from_caller());
                reach.reads_calls_above |= callee.reads_calls_above;
                let Some(counted) = &callee.counted else {
                    continue;
                };
                let count = match matched_arg_index(arguments, &callee.formals, &counted.formal) {
                    Some(argument) => counts[argument].clone(),
                    None if arguments.passes_dots() => FrameCount::Unknown,
                    None => counted
                        .default
                        .map_or(FrameCount::Unknown, FrameCount::Exactly),
                };
                reach.add(count.plus(counted.plus - 1), function);
            }
        }
    }
    reach
}
