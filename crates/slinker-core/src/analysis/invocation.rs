use super::arguments::{MatchScope, declared_callables, match_arguments, matched_arg_index};
use super::environments::WrittenLocals;
use super::package_questions::is_compared_with_empty_text;
use super::resolution::{ReferenceUse, Resolution};
use super::s3::{CallableId, callable_target};
use super::state::{AnalyzerState, ParsedSite};
use crate::Result;
use crate::analysis::{Need, NodeId, RejectCode};
use crate::package::PackageProvider;
use crate::package::{Atom, BindingName, PackageId};
use crate::syntax::{
    CallArgument, CallId, CallSite, CalledFunction, FunctionOrigin, ParsedExpression, ParsedRFile,
    SourceId, Span, StaticArg, TextRange,
};
use std::collections::{HashMap, HashSet};

pub(super) type ClassDomain = Option<Vec<Vec<String>>>;

#[derive(Clone, Debug)]
pub(super) struct InvocationArgument {
    pub(super) name: Option<Atom>,
    pub(super) classes: ClassDomain,
    pub(super) value: PassedValue,
    pub(super) span: Option<TextRange>,
    held_in: Option<LocalVariable>,
    forwards_dots: bool,
}

#[derive(Clone, Debug)]
pub(super) enum PassedValue {
    Functions(Vec<(Resolution, BindingName)>),
    Text(Atom),
    Forwarded(OwnFormal),
    Unknown,
}

pub(super) enum CalledValue {
    Functions {
        named: Vec<(Resolution, BindingName)>,
        producers: Vec<CallId>,
    },
    Parameter(OwnFormal),
    Unknown,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) struct OwnFormal {
    pub(super) callable: CallableId,
    pub(super) formals: Vec<String>,
    pub(super) formal: String,
    pub(super) source: SourceId,
}

pub(super) struct FunctionObligation {
    pub(super) node: NodeId,
    pub(super) package: PackageId,
    pub(super) formal: OwnFormal,
    pub(super) callee: Atom,
    pub(super) span: Span,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) struct LocalVariable {
    pub(super) function: SourceId,
    pub(super) name: Atom,
}

pub(super) struct HeldFunction {
    pub(super) variable: Option<Atom>,
    pub(super) node: NodeId,
    pub(super) package: PackageId,
    pub(super) binding: String,
    pub(super) callee: Atom,
    pub(super) span: Span,
}

#[derive(Clone, Debug)]
pub(super) struct Invocation {
    pub(super) source: SourceId,
    pub(super) call: TextRange,
    pub(super) arguments: Vec<InvocationArgument>,
    compares_with_empty_text: bool,
}

impl Invocation {
    pub(super) fn argument_for(
        &self,
        formals: &[String],
        formal: &str,
    ) -> Option<&InvocationArgument> {
        if self.arguments.iter().any(|argument| argument.forwards_dots) {
            return None;
        }
        let target = formals.iter().position(|candidate| candidate == formal)?;
        let matched = match_arguments(
            self.arguments
                .iter()
                .map(|argument| argument.name.as_deref()),
            formals,
            MatchScope::Signature,
        )
        .ok()?;
        Some(&self.arguments[matched.argument(target)?])
    }

    pub(super) fn new(
        parsed: &ParsedRFile,
        source: SourceId,
        call: &CallSite,
        values: Vec<PassedValue>,
        keep: impl Fn(usize) -> bool,
    ) -> Self {
        let arguments = call
            .arguments
            .iter()
            .zip(values)
            .enumerate()
            .filter(|(index, _)| keep(*index))
            .map(|(_, (argument, value))| InvocationArgument {
                value,
                span: argument.span,
                held_in: argument.binding.as_ref().map(|binding| LocalVariable {
                    function: source,
                    name: binding.name.clone(),
                }),
                name: argument.name.clone(),
                classes: argument
                    .binding
                    .as_ref()
                    .and_then(|binding| parsed.class_domain_for(binding, call.scope)),
                forwards_dots: argument.name.is_none()
                    && matches!(
                        &argument.value,
                        Some(StaticArg::Symbol(symbol)) if symbol == "..."
                    ),
            })
            .collect();
        Self {
            source,
            call: call.span,
            arguments,
            compares_with_empty_text: false,
        }
    }

    fn through_apply(forwarded: Self, positional_elements: usize) -> Self {
        let elements = (0..positional_elements).map(|_| InvocationArgument {
            name: None,
            classes: None,
            value: PassedValue::Unknown,
            span: None,
            held_in: None,
            forwards_dots: false,
        });
        Self {
            source: forwarded.source,
            call: forwarded.call,
            arguments: elements.chain(forwarded.arguments).collect(),
            compares_with_empty_text: false,
        }
    }

    pub(super) fn arguments_that_may_supply(
        &self,
        formals: &[Atom],
        formal: &str,
    ) -> Option<Vec<&InvocationArgument>> {
        let matched = match_arguments(
            self.arguments
                .iter()
                .map(|argument| argument.name.as_deref()),
            formals,
            MatchScope::Projection,
        )
        .ok()?;
        let owner_of = |index: usize| {
            formals
                .iter()
                .enumerate()
                .filter(|(_, candidate)| candidate.as_str() != "...")
                .find(|(position, _)| matched.argument(*position) == Some(index))
                .map_or("...", |(_, candidate)| candidate.as_str())
        };
        Some(
            self.arguments
                .iter()
                .enumerate()
                .filter(|(index, argument)| argument.forwards_dots || owner_of(*index) == formal)
                .map(|(_, argument)| argument)
                .collect(),
        )
    }

    pub(super) fn only_argument_supplying(
        &self,
        formals: &[Atom],
        formal: &str,
    ) -> Option<Option<&InvocationArgument>> {
        let supplied = self.arguments_that_may_supply(formals, formal)?;
        let mut named = supplied.iter().filter(|argument| !argument.forwards_dots);
        match (named.next(), named.next()) {
            (Some(argument), None) => Some(Some(argument)),
            (None, _) if supplied.is_empty() => Some(None),
            _ => None,
        }
    }

    fn may_supply(&self, formals: &[String], formal: &str) -> bool {
        if self.arguments.iter().any(|argument| argument.forwards_dots) {
            return true;
        }
        let Some(target) = formals.iter().position(|candidate| candidate == formal) else {
            return true;
        };
        match match_arguments(
            self.arguments
                .iter()
                .map(|argument| argument.name.as_deref()),
            formals,
            MatchScope::Signature,
        ) {
            Ok(matched) => matched.argument(target).is_some(),
            Err(_) => true,
        }
    }
}

#[derive(Default)]
pub(super) struct InvocationModel {
    uses: HashMap<CallableId, CallerCoverage>,
    pinned: Vec<PinnedUse>,
    functions: Vec<FunctionObligation>,
    held: Vec<HeldFunction>,
    written: WrittenLocals,
}

#[derive(Default)]
pub(super) enum CallerCoverage {
    #[default]
    Pending,
    Known {
        first: Invocation,
        rest: Vec<Invocation>,
    },
    Open,
}

impl CallerCoverage {
    pub(super) fn pending(&self) -> bool {
        matches!(self, Self::Pending)
    }
    pub(super) fn open(&self) -> bool {
        matches!(self, Self::Open)
    }
    pub(super) fn invocations(&self) -> impl Iterator<Item = &Invocation> {
        let (first, rest) = match self {
            Self::Known { first, rest } => (Some(first), rest.as_slice()),
            Self::Pending | Self::Open => (None, &[][..]),
        };
        first.into_iter().chain(rest)
    }
}

impl InvocationModel {
    pub(super) fn record(&mut self, callable: CallableId, invocation: Option<Invocation>) {
        let entry = self.uses.entry(callable).or_default();
        match (entry, invocation) {
            (entry, None) => *entry = CallerCoverage::Open,
            (entry @ CallerCoverage::Pending, Some(first)) => {
                *entry = CallerCoverage::Known {
                    first,
                    rest: Vec::new(),
                }
            }
            (CallerCoverage::Known { rest, .. }, Some(invocation)) => rest.push(invocation),
            (CallerCoverage::Open, Some(_)) => {}
        }
    }

    pub(super) fn record_unclassified(&mut self, callable: CallableId) {
        self.record(callable, None);
    }

    fn is_unclassified(&self, callable: &CallableId) -> bool {
        self.coverage(callable).open()
    }

    pub(super) fn coverage(&self, callable: &CallableId) -> &CallerCoverage {
        self.uses.get(callable).unwrap_or(&CallerCoverage::Pending)
    }

    fn may_supply(&self, callable: &CallableId, formals: &[String], formal: &str) -> bool {
        let coverage = self.coverage(callable);
        coverage.open()
            || coverage.pending()
            || coverage
                .invocations()
                .any(|invocation| invocation.may_supply(formals, formal))
    }
}

struct ApplyFamily {
    own_formals: &'static [&'static str],
    function: &'static str,
    control: &'static [&'static str],
    positional_elements: usize,
    forwards_extras: bool,
}

fn apply_family(callee: &str) -> Option<ApplyFamily> {
    let family = match callee {
        "lapply" => ApplyFamily {
            own_formals: &["X", "FUN"],
            function: "FUN",
            control: &[],
            positional_elements: 1,
            forwards_extras: true,
        },
        "sapply" => ApplyFamily {
            own_formals: &["X", "FUN"],
            function: "FUN",
            control: &["simplify", "USE.NAMES"],
            positional_elements: 1,
            forwards_extras: true,
        },
        "vapply" => ApplyFamily {
            own_formals: &["X", "FUN", "FUN.VALUE"],
            function: "FUN",
            control: &["USE.NAMES"],
            positional_elements: 1,
            forwards_extras: true,
        },
        "Map" => ApplyFamily {
            own_formals: &["f"],
            function: "f",
            control: &["SIMPLIFY", "USE.NAMES"],
            positional_elements: 0,
            forwards_extras: true,
        },
        "Filter" => ApplyFamily {
            own_formals: &["f", "x"],
            function: "f",
            control: &[],
            positional_elements: 1,
            forwards_extras: false,
        },
        "Reduce" => ApplyFamily {
            own_formals: &["f", "x", "init", "right", "accumulate", "simplify"],
            function: "f",
            control: &[],
            positional_elements: 2,
            forwards_extras: false,
        },
        _ => return None,
    };
    Some(family)
}

impl<P: PackageProvider> AnalyzerState<P> {
    pub(super) fn base_apply_invocation(
        &self,
        site: ParsedSite<'_>,
        parsed: &ParsedRFile,
        expression: &ParsedExpression,
        function_span: &crate::syntax::TextRange,
    ) -> Result<Option<Invocation>> {
        for call in &expression.calls {
            if call.callee == "do.call" {
                if let Some(invocation) =
                    self.do_call_invocation(site, parsed, expression, call, function_span)?
                {
                    return Ok(Some(invocation));
                }
                continue;
            }
            let Some(family) = apply_family(&call.callee) else {
                continue;
            };
            let Some(function) = matched_arg_index(call, family.own_formals, family.function)
            else {
                continue;
            };
            if call.arg_span(function) != Some(function_span)
                || !self.call_resolves_definitely_to_base(
                    site.source,
                    site.package,
                    site.image,
                    site.lexical_environment,
                    call,
                )?
            {
                continue;
            }
            let own = family
                .own_formals
                .iter()
                .filter_map(|formal| matched_arg_index(call, family.own_formals, formal))
                .collect::<Vec<_>>();
            let named = |index: usize, names: &[&str]| {
                call.arg_name(index)
                    .is_some_and(|name| names.contains(&name))
            };
            if call
                .arguments
                .iter()
                .any(|argument| argument.name.as_deref() == Some("MoreArgs"))
            {
                return Ok(None);
            }
            let forwarded = self.invocation_of(site, parsed, expression, call, |index| {
                family.forwards_extras && !own.contains(&index) && !named(index, family.control)
            })?;
            return Ok(Some(Invocation::through_apply(
                forwarded,
                family.positional_elements,
            )));
        }
        Ok(None)
    }

    fn do_call_invocation(
        &self,
        site: ParsedSite<'_>,
        parsed: &ParsedRFile,
        expression: &ParsedExpression,
        call: &CallSite,
        function_span: &crate::syntax::TextRange,
    ) -> Result<Option<Invocation>> {
        let formals = ["what", "args", "quote", "envir"];
        let span_of = |formal: &str| {
            let index = matched_arg_index(call, &formals, formal)?;
            call.arg_span(index)
        };
        if span_of("what") != Some(function_span) {
            return Ok(None);
        }
        let Some(args_span) = span_of("args") else {
            return Ok(None);
        };
        let Some(list) = expression
            .calls
            .iter()
            .find(|candidate| candidate.callee == "list" && candidate.span == *args_span)
        else {
            return Ok(None);
        };
        let resolves_to_base = |state: &Self, call: &CallSite| {
            state.call_resolves_definitely_to_base(
                site.source,
                site.package,
                site.image,
                site.lexical_environment,
                call,
            )
        };
        if !resolves_to_base(self, call)? || !resolves_to_base(self, list)? {
            return Ok(None);
        }
        self.invocation_of(site, parsed, expression, list, |_| true)
            .map(Some)
    }

    pub(super) fn invocation_of(
        &self,
        site: ParsedSite<'_>,
        parsed: &ParsedRFile,
        expression: &ParsedExpression,
        call: &CallSite,
        keep: impl Fn(usize) -> bool,
    ) -> Result<Invocation> {
        let values = call
            .arguments
            .iter()
            .map(|argument| self.passed_value(site, expression, argument))
            .collect::<Result<Vec<_>>>()?;
        Ok(Invocation {
            compares_with_empty_text: is_compared_with_empty_text(expression, call.span),
            ..Invocation::new(parsed, site.source, call, values, keep)
        })
    }

    fn passed_value(
        &self,
        site: ParsedSite<'_>,
        expression: &ParsedExpression,
        argument: &CallArgument,
    ) -> Result<PassedValue> {
        match &argument.value {
            Some(StaticArg::Symbol(name)) => {
                if !expression.fixed_names.contains(name) {
                    return Ok(PassedValue::Unknown);
                }
                if let Some(formal) = self.own_formal(site, expression, name) {
                    return Ok(PassedValue::Forwarded(formal));
                }
            }
            Some(StaticArg::String(text)) => return Ok(PassedValue::Text(text.clone())),
            None if argument.is_function_literal => {}
            _ => return Ok(PassedValue::Unknown),
        }
        let Some(functions) = &argument.functions else {
            return Ok(PassedValue::Unknown);
        };
        let assigned_later = functions.iter().any(|function| {
            matches!(function, FunctionOrigin::Named(callable) if callable.package.is_none()
                && argument
                    .binding
                    .as_ref()
                    .is_some_and(|binding| binding.name.as_str() == callable.name.as_str()))
        });
        if assigned_later {
            return Ok(PassedValue::Unknown);
        }
        self.functions_at(site, functions)
            .map(PassedValue::Functions)
    }

    pub(super) fn called_value(
        &self,
        site: ParsedSite<'_>,
        expression: &ParsedExpression,
        call: &CallSite,
    ) -> Result<CalledValue> {
        if !expression.fixed_names.contains(&call.callee) {
            return Ok(CalledValue::Unknown);
        }
        if let Some(formal) = self.own_formal(site, expression, &call.callee) {
            return Ok(CalledValue::Parameter(formal));
        }
        let Some(functions) = &call.callee_functions else {
            return Ok(CalledValue::Unknown);
        };
        let mut written = Vec::new();
        let mut producers = Vec::new();
        for function in functions.iter() {
            match function {
                CalledFunction::Written(origin) => written.push(origin.clone()),
                CalledFunction::Returned(span) => {
                    let Some(producer) = expression.calls.spanning(*span) else {
                        return Ok(CalledValue::Unknown);
                    };
                    producers.push(producer.id());
                }
            }
        }
        Ok(CalledValue::Functions {
            named: self.functions_at(site, &written)?,
            producers,
        })
    }

    fn functions_at(
        &self,
        site: ParsedSite<'_>,
        functions: &[FunctionOrigin],
    ) -> Result<Vec<(Resolution, BindingName)>> {
        let mut named = Vec::new();
        for function in functions {
            if let FunctionOrigin::Named(callable) = function {
                let resolution = self.declared_callable_resolution(
                    site.package,
                    site.image,
                    site.lexical_environment,
                    callable,
                )?;
                named.push((resolution, callable.name.clone()));
            }
        }
        Ok(named)
    }

    pub(super) fn own_formal(
        &self,
        site: ParsedSite<'_>,
        expression: &ParsedExpression,
        name: &str,
    ) -> Option<OwnFormal> {
        let callable = CallableId {
            package: site.package,
            binding: site.binding.into(),
        };
        let is_binding = self.need_node(&Need::Binding {
            package: site.package,
            binding: callable.binding.clone(),
        }) == site.node;
        (is_binding
            && name != "..."
            && expression.fixed_names.contains(name)
            && expression
                .parameters
                .iter()
                .any(|parameter| parameter.as_str() == name))
        .then(|| OwnFormal {
            callable,
            formals: expression
                .parameters
                .iter()
                .map(|parameter| parameter.as_str().to_owned())
                .collect(),
            formal: name.to_owned(),
            source: site.source,
        })
    }

    pub(super) fn finalize_function_arguments(&self) -> Result<()> {
        for held in self.invocations.lock().take_changeable_functions() {
            self.diagnostic(
                held.node,
                held.package,
                Some(&held.binding),
                RejectCode::DynamicLookup,
                format!(
                    "{}() calls a function held in a local variable, and other code may replace it with a name to look up",
                    held.callee
                ),
                Some(held.span),
            );
        }
        let obligations = self.invocations.lock().take_function_obligations();
        for obligation in obligations {
            let passed = self.invocations.lock().functions_passed(&obligation.formal);
            let known = match passed {
                None => false,
                Some(functions) => {
                    let mut known = true;
                    for (resolution, name) in functions {
                        known &= self.resolves_to_function(&resolution, &name)?;
                    }
                    known
                }
            };
            if !known {
                self.diagnostic(
                    obligation.node,
                    obligation.package,
                    Some(&obligation.formal.callable.binding),
                    RejectCode::DynamicLookup,
                    format!(
                        "{}() calls argument `{}`, and not every caller of `{}` is known to pass a function",
                        obligation.callee,
                        obligation.formal.formal,
                        obligation.formal.callable.binding
                    ),
                    Some(obligation.span),
                );
            }
        }
        Ok(())
    }
}

pub(super) struct PinnedUse {
    pub(super) node: NodeId,
    pub(super) package: PackageId,
    pub(super) callable: CallableId,
    pub(super) formals: Vec<String>,
    pub(super) formal: String,
    pub(super) value: String,
    pub(super) span: Span,
}

impl InvocationModel {
    pub(super) fn pin_default(&mut self, pinned: PinnedUse) {
        self.pinned.push(pinned);
    }

    pub(super) fn require_function(&mut self, obligation: FunctionObligation) {
        self.functions.push(obligation);
    }

    pub(super) fn hold_function(&mut self, held: HeldFunction) {
        self.held.push(held);
    }

    pub(super) fn relies_on_local_values(&self) -> bool {
        !(self.held.is_empty() && self.functions.is_empty() && self.pinned.is_empty())
    }

    pub(super) fn record_written_locals(&mut self, written: WrittenLocals) {
        self.written = written;
    }

    pub(super) fn texts_seen_passed(&self, formal: OwnFormal) -> HashSet<Atom> {
        let mut texts = HashSet::new();
        let mut seen = HashSet::from([formal.clone()]);
        let mut pending = vec![formal];
        while let Some(formal) = pending.pop() {
            for invocation in self.coverage(&formal.callable).invocations() {
                match invocation
                    .argument_for(&formal.formals, &formal.formal)
                    .map(|argument| &argument.value)
                {
                    Some(PassedValue::Text(text)) => {
                        texts.insert(text.clone());
                    }
                    Some(PassedValue::Forwarded(outer)) if seen.insert(outer.clone()) => {
                        pending.push(outer.clone());
                    }
                    _ => {}
                }
            }
        }
        texts
    }

    fn take_changeable_functions(&mut self) -> Vec<HeldFunction> {
        std::mem::take(&mut self.held)
            .into_iter()
            .filter(|held| match &held.variable {
                Some(name) => self.written.includes(held.span.source, name),
                None => self.written.includes_any_of(held.span.source),
            })
            .collect()
    }

    pub(super) fn take_function_obligations(&mut self) -> Vec<FunctionObligation> {
        std::mem::take(&mut self.functions)
    }

    pub(super) fn functions_passed(
        &self,
        formal: &OwnFormal,
    ) -> Option<Vec<(Resolution, BindingName)>> {
        let mut functions = Vec::new();
        for value in self.values_passed(formal)? {
            match value {
                PassedValue::Functions(named) => functions.extend(named.iter().cloned()),
                PassedValue::Text(_) | PassedValue::Forwarded(_) | PassedValue::Unknown => {
                    return None;
                }
            }
        }
        Some(functions)
    }

    pub(super) fn may_use_default(
        &self,
        callable: &CallableId,
        formals: &[String],
        formal: &str,
    ) -> bool {
        let coverage = self.coverage(callable);
        coverage.open()
            || coverage.pending()
            || coverage.invocations().any(|invocation| {
                invocation
                    .argument_for(formals, formal)
                    .is_none_or(|argument| matches!(argument.value, PassedValue::Forwarded(_)))
            })
    }

    pub(super) fn may_pass_text(&self, formal: &OwnFormal, matches: impl Fn(&str) -> bool) -> bool {
        self.values_passed(formal).is_none_or(|values| {
            values.into_iter().any(|value| match value {
                PassedValue::Text(text) => matches(text.as_str()),
                PassedValue::Functions(_) | PassedValue::Forwarded(_) | PassedValue::Unknown => {
                    true
                }
            })
        })
    }

    fn values_passed(&self, formal: &OwnFormal) -> Option<Vec<&PassedValue>> {
        let mut values = Vec::new();
        let mut seen = HashSet::from([formal.clone()]);
        let mut pending = vec![formal.clone()];
        while let Some(formal) = pending.pop() {
            let coverage = self.coverage(&formal.callable);
            if coverage.open()
                || coverage.pending()
                || self.written.includes(formal.source, &formal.formal)
            {
                return None;
            }
            for invocation in coverage.invocations() {
                let argument = invocation.argument_for(&formal.formals, &formal.formal)?;
                if argument
                    .held_in
                    .as_ref()
                    .is_some_and(|local| self.written.includes(local.function, &local.name))
                {
                    return None;
                }
                match &argument.value {
                    PassedValue::Forwarded(outer) => {
                        if seen.insert(outer.clone()) {
                            pending.push(outer.clone());
                        }
                    }
                    value => values.push(value),
                }
            }
        }
        Some(values)
    }

    pub(super) fn every_caller_compares_with_empty_text(&self, callable: &CallableId) -> bool {
        let coverage = self.coverage(callable);
        !coverage.open()
            && !coverage.pending()
            && coverage
                .invocations()
                .all(|invocation| invocation.compares_with_empty_text)
    }

    pub(super) fn violated_pins(&mut self) -> Vec<PinnedUse> {
        let pinned = std::mem::take(&mut self.pinned);
        pinned
            .into_iter()
            .filter(|pin| {
                self.written.includes(pin.span.source, &pin.formal)
                    || self.is_unclassified(&pin.callable)
                    || self.may_supply(&pin.callable, &pin.formals, &pin.formal)
            })
            .collect()
    }
}

impl<P: PackageProvider> AnalyzerState<P> {
    pub(super) fn process_declared_callable_calls(
        &self,
        site: ParsedSite<'_>,
        parsed: &ParsedRFile,
        expression: &ParsedExpression,
    ) -> Result<()> {
        for call in &expression.calls {
            let function = match (call.callee.as_str(), apply_family(&call.callee)) {
                ("do.call", _) => {
                    matched_arg_index(call, &["what", "args", "quote", "envir"], "what")
                }
                (_, Some(family)) => matched_arg_index(call, family.own_formals, family.function),
                _ => None,
            };
            let Some(function) = function else {
                continue;
            };
            let Some(callables) = declared_callables(parsed, call, function) else {
                continue;
            };
            if !self.guards_active(site, &call.guards, &call.span.in_source(site.source))?
                || !self.call_resolves_definitely_to_base(
                    site.source,
                    site.package,
                    site.image,
                    site.lexical_environment,
                    call,
                )?
            {
                continue;
            }
            let invocation = match call.arg_span(function) {
                Some(span) => self.base_apply_invocation(site, parsed, expression, span)?,
                None => None,
            };
            for callable in callables {
                let resolution = self.declared_callable_resolution(
                    site.package,
                    site.image,
                    site.lexical_environment,
                    &callable,
                )?;
                let target = callable_target(&resolution);
                self.require_resolved(
                    site.node,
                    site.package,
                    Some(site.binding),
                    resolution,
                    call.span.in_source(site.source),
                    ReferenceUse::Recorded,
                );
                if let Some(target) = target {
                    self.record_use(target, invocation.clone())?;
                }
            }
        }
        Ok(())
    }
}
