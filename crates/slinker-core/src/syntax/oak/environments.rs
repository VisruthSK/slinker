use super::census::{
    argument_name, node_name, parameter_name, statement_expressions, static_arg_of,
};
use super::declarations::{declaration_call, literal_strings};
use super::enclosures::{modified_name, replaced_object, replacement_target, replacement_value};
use super::{OakParseContext, ast_span, is_base_call, outer_function};
use crate::package::Atom;
use crate::syntax::facts::{
    CallArgument, CallSite, CalleeKind, CallerFrames, Calls, DefaultEnvironment, EnvironmentFlows,
    EnvironmentOrigins, PassedEnvironment, SemanticIssue, SemanticIssueKind, StaticArg, ValuePart,
    WrittenEnvironment,
};
use crate::syntax::source::TextRange;
use air_r_syntax::{AnyRExpression, RArgument, RCall, RFunctionDefinition};
use biome_rowan::{AstNode, AstSeparatedList};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

pub(super) struct Environments<'a> {
    calls: &'a Calls,
    context: &'a OakParseContext,
    assigned: BTreeMap<String, Vec<Assigned>>,
    parameters: BTreeSet<String>,
    defaults: BTreeMap<String, AnyRExpression>,
    nested_parameters: BTreeSet<String>,
    passed_to_nested: EnvironmentOrigins,
    members_passed_to_nested: EnvironmentOrigins,
    steps: RefCell<HashMap<Step, Rc<Traced>>>,
    settled: RefCell<HashMap<Step, Rc<EnvironmentOrigins>>>,
}

struct Assigned {
    value: AnyRExpression,
    place: Place,
}

#[derive(Clone, Copy)]
enum Place {
    Whole,
    Member,
    EachMember,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum Step {
    Name(String, ValuePart),
    Default(String, ValuePart),
    Result(RFunctionDefinition, ValuePart),
}

#[derive(Default)]
struct Traced {
    origins: EnvironmentOrigins,
    next: Vec<Step>,
    calls: HashSet<(TextRange, ValuePart)>,
}

impl<'a> Environments<'a> {
    pub(super) fn collect(
        expressions: &[AnyRExpression],
        calls: &'a Calls,
        context: &'a OakParseContext,
    ) -> (EnvironmentFlows, Vec<SemanticIssue>) {
        let outer = expressions.iter().find_map(outer_function);
        let mut environments = Self {
            calls,
            context,
            assigned: BTreeMap::new(),
            parameters: BTreeSet::new(),
            defaults: BTreeMap::new(),
            nested_parameters: BTreeSet::new(),
            passed_to_nested: EnvironmentOrigins::default(),
            members_passed_to_nested: EnvironmentOrigins::default(),
            steps: RefCell::default(),
            settled: RefCell::default(),
        };
        let is_outer = |expression: &AnyRExpression| matches!(expression, AnyRExpression::RFunctionDefinition(function) if outer.as_ref() == Some(function));
        environments.defaults = expressions
            .iter()
            .filter(|expression| is_outer(expression))
            .flat_map(names_with_values)
            .collect();
        for (name, assigned) in expressions
            .iter()
            .filter(|expression| !is_outer(expression))
            .flat_map(assignments)
        {
            environments
                .assigned
                .entry(name)
                .or_default()
                .push(assigned);
        }
        for expression in expressions {
            if let AnyRExpression::RFunctionDefinition(function) = expression {
                let names = parameter_names(function);
                if outer.as_ref() == Some(function) {
                    environments.parameters.extend(names);
                } else {
                    environments.nested_parameters.extend(names);
                }
            }
        }
        environments.passed_to_nested =
            environments.arguments_of_nested_functions(expressions, ValuePart::Whole);
        environments.forget_steps();
        environments.members_passed_to_nested =
            environments.arguments_of_nested_functions(expressions, ValuePart::Member);
        environments.forget_steps();

        let mut issues = Vec::new();
        let mut flows = EnvironmentFlows::default();
        for expression in expressions {
            for written in environments.written_by(expression) {
                if written.origins.is_caller() {
                    issues.push(SemanticIssue {
                        kind: SemanticIssueKind::UnsupportedControl,
                        message: format!("`{}` changes its caller's variables", written.operation),
                        span: Some(written.span),
                    });
                }
                flows.written.push(written);
            }
            flows.passed.extend(environments.passed_by(expression));
            flows.runs_a_computed_function |= runs_a_computed_function(expression);
            flows.handed.extend(environments.handed_by(expression));
            flows.handed.extend(environments.stored_by(expression));
        }
        for (parameter, value) in &environments.defaults {
            for part in [ValuePart::Whole, ValuePart::Member] {
                let origins = environments.of_part(value, part);
                if !origins.is_empty() {
                    flows.defaults.push(DefaultEnvironment {
                        parameter: Atom::from(parameter.as_str()),
                        part,
                        origins,
                    });
                }
            }
        }
        if let Some(body) = outer.and_then(|function| function.body().ok()) {
            flows.returned = environments.of_result(&body, ValuePart::Whole);
            flows.returned_members = environments.of_result(&body, ValuePart::Member);
            if flows.returned.is_own || flows.returned_members.is_own {
                flows.handed.push(EnvironmentOrigins {
                    is_own: true,
                    ..EnvironmentOrigins::default()
                });
            }
        }
        flows
            .written
            .retain(|written| !written.origins.is_unchecked());
        (flows, issues)
    }

    fn arguments_of_nested_functions(
        &self,
        expressions: &[AnyRExpression],
        part: ValuePart,
    ) -> EnvironmentOrigins {
        let mut passed = EnvironmentOrigins::default();
        if self.nested_parameters.is_empty() {
            return passed;
        }
        for expression in expressions {
            let AnyRExpression::RCall(call) = expression else {
                continue;
            };
            let calls_nested = self
                .calls
                .spanning(ast_span(expression))
                .is_some_and(|call| call.callee_kind != CalleeKind::DefinitelyExternal)
                || matches!(
                    call.function(),
                    Ok(AnyRExpression::RParenthesizedExpression(_))
                );
            if calls_nested {
                for value in argument_values(call) {
                    passed.extend(self.of_part(&value, part));
                }
            }
        }
        if passed.is_own {
            passed.caller = passed.caller.max(CallerFrames::Direct);
            passed.is_own = false;
        }
        passed
    }

    fn of(&self, expression: &AnyRExpression) -> EnvironmentOrigins {
        self.of_part(expression, ValuePart::Whole)
    }

    fn of_part(&self, expression: &AnyRExpression, part: ValuePart) -> EnvironmentOrigins {
        let mut traced = Traced::default();
        self.trace(expression, part, &mut traced);
        self.settle(traced)
    }

    fn of_result(&self, body: &AnyRExpression, part: ValuePart) -> EnvironmentOrigins {
        let mut traced = Traced::default();
        self.trace_result(body, part, &mut traced);
        self.settle(traced)
    }

    fn forget_steps(&mut self) {
        self.steps.get_mut().clear();
        self.settled.get_mut().clear();
    }

    fn settle(&self, traced: Traced) -> EnvironmentOrigins {
        let mut origins = traced.origins;
        for step in traced.next {
            origins.extend(self.settled_step(&step).as_ref().clone());
        }
        origins
    }

    fn settled_step(&self, first: &Step) -> Rc<EnvironmentOrigins> {
        if let Some(settled) = self.settled.borrow().get(first) {
            return Rc::clone(settled);
        }
        let mut origins = EnvironmentOrigins::default();
        let mut seen = HashSet::new();
        let mut pending = vec![(first.clone(), false)];
        while let Some((step, of_default)) = pending.pop() {
            let of_default = of_default || matches!(step, Step::Default(..));
            if !seen.insert((step.clone(), of_default)) {
                continue;
            }
            let traced = self.traced_step(&step);
            if of_default {
                origins.is_own |= traced.origins.is_own;
            } else {
                origins.extend(traced.origins.clone());
            }
            pending.extend(traced.next.iter().map(|step| (step.clone(), of_default)));
        }
        let settled = Rc::new(origins);
        self.settled
            .borrow_mut()
            .insert(first.clone(), Rc::clone(&settled));
        settled
    }

    fn traced_step(&self, step: &Step) -> Rc<Traced> {
        if let Some(traced) = self.steps.borrow().get(step) {
            return Rc::clone(traced);
        }
        let mut traced = Traced::default();
        match step {
            Step::Name(name, part) => self.trace_assigned(name, *part, &mut traced),
            Step::Default(name, part) => {
                if let Some(default) = self.defaults.get(name) {
                    self.trace(default, *part, &mut traced);
                }
            }
            Step::Result(function, part) => {
                if let Ok(body) = function.body() {
                    self.trace_result(&body, *part, &mut traced);
                }
            }
        }
        let traced = Rc::new(traced);
        self.steps
            .borrow_mut()
            .insert(step.clone(), Rc::clone(&traced));
        traced
    }

    fn trace_result(&self, body: &AnyRExpression, part: ValuePart, traced: &mut Traced) {
        self.trace(body, part, traced);
        for call in body.syntax().descendants().filter_map(RCall::cast) {
            let returns = call
                .function()
                .ok()
                .and_then(|function| node_name(&function))
                .is_some_and(|name| name == "return");
            if returns {
                for value in argument_values(&call) {
                    self.trace(&value, part, traced);
                }
            }
        }
    }

    fn local_functions(&self, callee: &AnyRExpression) -> Vec<RFunctionDefinition> {
        match callee {
            AnyRExpression::RFunctionDefinition(function) => vec![function.clone()],
            AnyRExpression::RParenthesizedExpression(inner) => inner
                .body()
                .map(|inner| self.local_functions(&inner))
                .unwrap_or_default(),
            _ => node_name(callee)
                .and_then(|name| self.assigned.get(&name))
                .into_iter()
                .flatten()
                .filter_map(|assigned| match (&assigned.value, assigned.place) {
                    (AnyRExpression::RFunctionDefinition(function), Place::Whole) => {
                        Some(function.clone())
                    }
                    _ => None,
                })
                .collect(),
        }
    }

    fn trace(&self, expression: &AnyRExpression, part: ValuePart, traced: &mut Traced) {
        match expression {
            AnyRExpression::RIdentifier(_) => {
                if let Some(name) = node_name(expression) {
                    traced.next.push(Step::Name(name, part));
                }
            }
            AnyRExpression::RDots(_) | AnyRExpression::RDotDotI(_) => {
                traced.next.push(Step::Name("...".to_owned(), part));
            }
            AnyRExpression::RParenthesizedExpression(inner) => {
                if let Ok(inner) = inner.body() {
                    self.trace(&inner, part, traced);
                }
            }
            AnyRExpression::RBracedStatements(block) => {
                if let Some(last) = statement_expressions(&block.statements()).last() {
                    self.trace(&last, part, traced);
                }
            }
            AnyRExpression::RIfStatement(statement) => {
                let branches = [
                    statement.consequence().ok(),
                    statement
                        .else_clause()
                        .and_then(|clause| clause.alternative().ok()),
                ];
                for branch in branches.into_iter().flatten() {
                    self.trace(&branch, part, traced);
                }
            }
            AnyRExpression::RBinaryExpression(binary) => {
                if let Some((_, value)) = names_with_values(expression).pop() {
                    self.trace(&value, part, traced);
                } else if binary
                    .operator()
                    .is_ok_and(|operator| operator.text_trimmed() == "%||%")
                {
                    for operand in [binary.left(), binary.right()].into_iter().flatten() {
                        self.trace(&operand, part, traced);
                    }
                }
            }
            AnyRExpression::RExtractExpression(_)
            | AnyRExpression::RSubset(_)
            | AnyRExpression::RSubset2(_) => {
                if let Some(object) = replaced_object(expression) {
                    self.trace(&object, ValuePart::Member, traced);
                }
            }
            AnyRExpression::RCall(call) => self.trace_call(call, part, traced),
            _ => {}
        }
    }

    fn trace_assigned(&self, name: &str, part: ValuePart, traced: &mut Traced) {
        for assigned in self.assigned.get(name).into_iter().flatten() {
            match (assigned.place, part) {
                (Place::Whole, _) => self.trace(&assigned.value, part, traced),
                (Place::Member, ValuePart::Whole) => {}
                (Place::Member, ValuePart::Member) => {
                    self.trace(&assigned.value, ValuePart::Whole, traced);
                    self.trace(&assigned.value, ValuePart::Member, traced);
                }
                (Place::EachMember, _) => {
                    self.trace(&assigned.value, ValuePart::Member, traced);
                }
            }
        }
        if part == ValuePart::Whole && name == ".GlobalEnv" {
            traced.origins.is_global = true;
        }
        if self.nested_parameters.contains(name) {
            traced.origins.extend(match part {
                ValuePart::Whole => self.passed_to_nested.clone(),
                ValuePart::Member => self.members_passed_to_nested.clone(),
            });
        }
        if self.defaults.contains_key(name) {
            traced.next.push(Step::Default(name.to_owned(), part));
        }
        if self.parameters.contains(name) {
            traced.origins.add_parameter(Atom::from(name), part);
        }
    }

    fn trace_call(&self, call: &RCall, part: ValuePart, traced: &mut Traced) {
        if !traced.calls.insert((ast_span(call), part)) {
            return;
        }
        let functions = call
            .function()
            .map(|callee| self.local_functions(&callee))
            .unwrap_or_default();
        for function in functions {
            traced.next.push(Step::Result(function, part));
        }
        let Some(site) = self.calls.spanning(ast_span(call)) else {
            return;
        };
        let values = argument_values(call).collect::<Vec<_>>();
        if site.callee == "setNames" {
            for value in &values {
                self.trace(value, part, traced);
            }
        }
        if !is_base_call(self.context, site) {
            traced.origins.calls.push((site.id(), part));
            return;
        }
        if applies_a_function(&site.callee)
            && self
                .applied_base_function(call, &site.callee)
                .is_some_and(|name| returns_a_frame(&name))
        {
            traced.origins.caller = CallerFrames::Any;
            return;
        }
        match (site.callee.as_str(), part) {
            ("append" | "c" | "list" | "pairlist", ValuePart::Member) => {
                for value in &values {
                    self.trace(value, ValuePart::Whole, traced);
                    self.trace(value, ValuePart::Member, traced);
                }
            }
            ("parent.frame", ValuePart::Whole) => {
                let caller = if is_nested(call) || !values.iter().all(is_one) {
                    CallerFrames::Any
                } else {
                    CallerFrames::Direct
                };
                traced.origins.caller = traced.origins.caller.max(caller);
            }
            ("sys.frames", _) => traced.origins.caller = CallerFrames::Any,
            ("environment", ValuePart::Whole) if values.is_empty() => traced.origins.is_own = true,
            ("globalenv", ValuePart::Whole) => traced.origins.is_global = true,
            ("sys.frame", ValuePart::Whole) => match values.first() {
                Some(value) if value.syntax().text_trimmed() == "sys.nframe()" => {
                    traced.origins.is_own = true;
                }
                Some(value) if value.syntax().text_trimmed() != "0" => {
                    traced.origins.caller = CallerFrames::Any;
                }
                _ => traced.origins.is_global = true,
            },
            ("as.environment" | "pos.to.env", ValuePart::Whole) => {
                if let Some(value) = values.first() {
                    if matches!(value, AnyRExpression::AnyRValue(_)) {
                        traced.origins.is_global = true;
                    } else {
                        self.trace(value, part, traced);
                    }
                }
            }
            ("parent.env", ValuePart::Whole) => {
                if is_nested(call) || !values.first().is_some_and(encloses_in_the_namespace) {
                    traced.origins.caller = CallerFrames::Any;
                }
            }
            ("attr", ValuePart::Whole) => {
                let reads_a_formula = values.iter().skip(1).any(|value| {
                    static_arg_of(value) == Some(StaticArg::String(".Environment".into()))
                });
                if reads_a_formula {
                    traced.origins.caller = CallerFrames::Any;
                }
                if let Some(value) = values.first() {
                    self.trace(value, ValuePart::Member, traced);
                }
            }
            ("structure", _) => {
                if let Some(value) = values.first() {
                    self.trace(value, part, traced);
                }
                if part == ValuePart::Member {
                    for attribute in values.iter().skip(1) {
                        self.trace(attribute, ValuePart::Whole, traced);
                        self.trace(attribute, ValuePart::Member, traced);
                    }
                }
            }
            ("as.list", ValuePart::Member) => {
                for value in &values {
                    self.trace(value, part, traced);
                }
            }
            ("dynGet" | "get" | "get0", _) => {
                if let Some(StaticArg::String(name)) = values.first().and_then(static_arg_of) {
                    traced.next.push(Step::Name(name.as_str().to_owned(), part));
                }
            }
            ("mget", ValuePart::Member) => {
                for name in values.first().and_then(literal_names).unwrap_or_default() {
                    traced.next.push(Step::Name(name.clone(), ValuePart::Whole));
                    traced.next.push(Step::Name(name, ValuePart::Member));
                }
            }
            ("eval" | "eval.parent" | "evalq" | "local", _) => {
                if let Some(value) = values.first() {
                    self.trace(value, part, traced);
                }
            }
            (
                "force"
                | "identity"
                | "invisible"
                | "rev"
                | "suppressMessages"
                | "suppressWarnings"
                | "switch"
                | "try"
                | "tryCatch"
                | "unlist"
                | "withCallingHandlers",
                _,
            ) => {
                for value in &values {
                    self.trace(value, part, traced);
                }
            }
            ("append" | "as.list" | "c" | "list" | "mget" | "pairlist", ValuePart::Whole) => {}
            (name, _) if returns_a_frame(name) || returns_no_argument(name) => {}
            (name, _) => {
                for value in &values {
                    self.trace(value, ValuePart::Whole, traced);
                    if part == ValuePart::Member || returns_a_member(name) {
                        self.trace(value, ValuePart::Member, traced);
                    }
                }
            }
        }
    }

    fn written_by(&self, expression: &AnyRExpression) -> Vec<WrittenEnvironment> {
        let mut written = Vec::new();
        if let Some(target) = replacement_target(expression) {
            let mut origins = EnvironmentOrigins::default();
            let mut target = target;
            while let Some(object) = replaced_object(&target) {
                let mut found = self.of(&object);
                if matches!(target, AnyRExpression::RCall(_)) {
                    found = EnvironmentOrigins {
                        caller: found.caller,
                        ..EnvironmentOrigins::default()
                    };
                }
                origins.extend(found);
                target = object;
            }
            written.push(WrittenEnvironment {
                operation: "<-".into(),
                span: ast_span(expression),
                origins,
            });
        }
        if let AnyRExpression::RCall(call) = expression
            && let Some(site) = self.calls.spanning(ast_span(expression))
            && is_base_call(self.context, site)
        {
            let mut origins = EnvironmentOrigins::default();
            for argument in environment_arguments(site) {
                let value =
                    argument_values(call).find(|value| argument.span == Some(ast_span(value)));
                if let Some(value) = value {
                    origins.extend(self.of(&value));
                }
            }
            if site.callee == "with" {
                origins = EnvironmentOrigins {
                    is_global: origins.is_global,
                    ..EnvironmentOrigins::default()
                };
            }
            written.push(WrittenEnvironment {
                operation: site.callee.clone(),
                span: site.span,
                origins,
            });
        }
        written.retain(|written| !written.origins.is_empty());
        written
    }

    fn handed_by(&self, expression: &AnyRExpression) -> Option<EnvironmentOrigins> {
        let AnyRExpression::RCall(call) = expression else {
            return None;
        };
        if !runs_a_computed_function(expression) {
            return None;
        }
        let mut origins = EnvironmentOrigins::default();
        for value in argument_values(call) {
            origins.extend(self.of_value(&value));
        }
        (!origins.is_empty()).then_some(origins)
    }

    fn of_value(&self, value: &AnyRExpression) -> EnvironmentOrigins {
        let mut origins = self.of_part(value, ValuePart::Whole);
        origins.extend(self.of_part(value, ValuePart::Member));
        origins
    }

    fn stored_by(&self, expression: &AnyRExpression) -> Option<EnvironmentOrigins> {
        let mut origins = EnvironmentOrigins::default();
        let is_placed =
            replacement_target(expression).is_some_and(|target| replaced_object(&target).is_some());
        if is_placed || assigns_outside_the_frame(expression) {
            origins.extend(self.of_value(&replacement_value(expression)?));
        } else if let AnyRExpression::RCall(call) = expression
            && let Some(site) = self.calls.spanning(ast_span(expression))
            && is_base_call(self.context, site)
        {
            let stored = stored_arguments(site);
            for value in argument_values(call) {
                if stored.contains(&Some(ast_span(&value))) {
                    origins.extend(self.of_value(&value));
                }
            }
        }
        (!origins.is_empty()).then_some(origins)
    }

    fn applied_base_function(&self, call: &RCall, applier: &str) -> Option<String> {
        let (formal, position) = match applier {
            "do.call" => ("what", 0),
            "lapply" | "sapply" | "vapply" => ("FUN", 1),
            "eapply" => ("FUN", 1),
            "apply" | "by" | "outer" | "tapply" => ("FUN", 2),
            "sweep" => ("FUN", 3),
            "mapply" => ("FUN", 0),
            "rapply" => ("f", 1),
            _ => ("f", 0),
        };
        let arguments = call
            .arguments()
            .ok()?
            .items()
            .iter()
            .filter_map(std::result::Result::ok)
            .collect::<Vec<_>>();
        let name_of = |argument: &RArgument| {
            argument
                .name_clause()
                .and_then(|clause| argument_name(&clause.name().ok()?))
        };
        let function = arguments
            .iter()
            .find(|argument| name_of(argument).as_deref() == Some(formal))
            .or_else(|| {
                arguments
                    .iter()
                    .filter(|argument| name_of(argument).is_none())
                    .nth(position)
            })?
            .value()?;
        if let AnyRExpression::RNamespaceExpression(access) = &function {
            let package = node_name(&access.left().ok()?)?;
            return (package == "base").then(|| node_name(&access.right().ok()?))?;
        }
        let name = node_name(&function)?;
        let is_local = self.assigned.contains_key(&name)
            || self.parameters.contains(&name)
            || self.nested_parameters.contains(&name);
        (!is_local && self.context.resolves_to_base(&name)).then_some(name)
    }

    fn passed_by(&self, expression: &AnyRExpression) -> Vec<PassedEnvironment> {
        let operands = operands(expression);
        if operands.is_empty() {
            return Vec::new();
        }
        let Some(site) = self.calls.spanning(ast_span(expression)) else {
            return Vec::new();
        };
        let is_base = is_base_call(self.context, site);
        if is_base && !applies_a_function(&site.callee) {
            return Vec::new();
        }
        let applied = match expression {
            AnyRExpression::RCall(call) if is_base => {
                self.applied_base_function(call, &site.callee)
            }
            _ => None,
        };
        if applied
            .as_deref()
            .is_some_and(|name| !writes_an_environment(name))
        {
            return Vec::new();
        }
        site.arguments
            .iter()
            .enumerate()
            .filter(|(argument, syntax)| {
                !is_base
                    || site.callee != "do.call"
                    || (*argument != 3 && syntax.name.as_deref() != Some("envir"))
            })
            .filter_map(|(argument, syntax)| {
                let value = operands
                    .iter()
                    .find(|&value| syntax.span == Some(ast_span(value)))?;
                Some((argument, value))
            })
            .flat_map(|(argument, value)| {
                [ValuePart::Whole, ValuePart::Member].map(|part| {
                    let mut origins = self.of_part(value, part);
                    if applied.is_some() {
                        origins.is_own = false;
                    }
                    PassedEnvironment {
                        call: site.id(),
                        argument,
                        part,
                        origins,
                    }
                })
            })
            .filter(|passed| !passed.origins.is_empty())
            .collect()
    }
}

fn runs_a_computed_function(expression: &AnyRExpression) -> bool {
    let AnyRExpression::RCall(call) = expression else {
        return false;
    };
    call.function().is_ok_and(|function| {
        let is_named = matches!(
            function,
            AnyRExpression::RIdentifier(_) | AnyRExpression::RNamespaceExpression(_)
        );
        !is_named && !is_function_literal(&function)
    })
}

fn is_function_literal(function: &AnyRExpression) -> bool {
    match function {
        AnyRExpression::RFunctionDefinition(_) => true,
        AnyRExpression::RParenthesizedExpression(inner) => {
            inner.body().is_ok_and(|inner| is_function_literal(&inner))
        }
        _ => false,
    }
}

pub(super) fn literal_names(value: &AnyRExpression) -> Option<Vec<String>> {
    match declaration_call(value) {
        Some((callee, names)) if callee == "c" => literal_strings(&names),
        Some(_) => None,
        None => literal_strings(std::slice::from_ref(value)),
    }
}

fn is_nested(call: &RCall) -> bool {
    call.syntax()
        .ancestors()
        .filter_map(RFunctionDefinition::cast)
        .nth(1)
        .is_some()
}

fn is_one(value: &AnyRExpression) -> bool {
    matches!(
        value.syntax().text_trimmed().to_string().as_str(),
        "1" | "1L"
    )
}

fn encloses_in_the_namespace(environment: &AnyRExpression) -> bool {
    declaration_call(environment).is_some_and(|(callee, _)| {
        matches!(
            callee.as_str(),
            "asNamespace" | "environment" | "globalenv" | "topenv"
        )
    })
}

fn returns_a_frame(name: &str) -> bool {
    matches!(
        name,
        "environment" | "globalenv" | "parent.frame" | "sys.frame" | "sys.frames"
    )
}

fn returns_a_member(name: &str) -> bool {
    matches!(
        name,
        "[[" | "$" | "Find" | "Recall" | "Reduce" | "do.call" | "getElement"
    )
}

fn returns_no_argument(name: &str) -> bool {
    name.starts_with("is.")
        || matches!(
            name,
            "abs"
                | "all"
                | "all.equal"
                | "any"
                | "anyDuplicated"
                | "anyNA"
                | "as.Date"
                | "as.character"
                | "as.double"
                | "as.factor"
                | "as.integer"
                | "as.logical"
                | "as.numeric"
                | "basename"
                | "bitwAnd"
                | "cat"
                | "ceiling"
                | "character"
                | "charmatch"
                | "chartr"
                | "class"
                | "colMeans"
                | "colSums"
                | "colnames"
                | "complete.cases"
                | "cumsum"
                | "date"
                | "deparse"
                | "deparse1"
                | "dim"
                | "dimnames"
                | "dirname"
                | "double"
                | "duplicated"
                | "enc2utf8"
                | "encodeString"
                | "endsWith"
                | "environmentName"
                | "exists"
                | "exp"
                | "factor"
                | "file.exists"
                | "file.path"
                | "findInterval"
                | "floor"
                | "formals"
                | "format"
                | "formatC"
                | "getOption"
                | "gettextf"
                | "grepl"
                | "gsub"
                | "identical"
                | "inherits"
                | "integer"
                | "isFALSE"
                | "isTRUE"
                | "length"
                | "lengths"
                | "levels"
                | "list.files"
                | "log"
                | "logical"
                | "ls"
                | "make.names"
                | "make.unique"
                | "match"
                | "match.arg"
                | "match.call"
                | "match.fun"
                | "max"
                | "mean"
                | "message"
                | "min"
                | "missing"
                | "mode"
                | "names"
                | "nargs"
                | "nchar"
                | "ncol"
                | "new.env"
                | "nlevels"
                | "noquote"
                | "normalizePath"
                | "nrow"
                | "numeric"
                | "nzchar"
                | "objects"
                | "order"
                | "paste"
                | "paste0"
                | "pmatch"
                | "pmax"
                | "pmin"
                | "prettyNum"
                | "prod"
                | "quote"
                | "range"
                | "readLines"
                | "regexpr"
                | "regmatches"
                | "rm"
                | "round"
                | "rowMeans"
                | "rowSums"
                | "rownames"
                | "seq"
                | "seq.int"
                | "seq_along"
                | "seq_len"
                | "shQuote"
                | "signif"
                | "sprintf"
                | "sqrt"
                | "startsWith"
                | "stop"
                | "storage.mode"
                | "strsplit"
                | "strtoi"
                | "sub"
                | "substitute"
                | "substr"
                | "substring"
                | "sum"
                | "sys.call"
                | "sys.function"
                | "system.file"
                | "tabulate"
                | "tempfile"
                | "toString"
                | "tolower"
                | "toupper"
                | "trimws"
                | "trunc"
                | "typeof"
                | "vapply"
                | "vector"
                | "warning"
                | "which"
                | "which.max"
                | "which.min"
                | "xor"
        )
}

fn writes_an_environment(name: &str) -> bool {
    applies_a_function(name)
        || matches!(
            name,
            "[[<-"
                | "$<-"
                | "assign"
                | "delayedAssign"
                | "eval"
                | "evalq"
                | "list2env"
                | "load"
                | "local"
                | "makeActiveBinding"
                | "remove"
                | "rm"
                | "sys.source"
        )
}

fn applies_a_function(callee: &str) -> bool {
    matches!(
        callee,
        "Filter"
            | "Find"
            | "Map"
            | "Position"
            | "Recall"
            | "Reduce"
            | "apply"
            | "by"
            | "do.call"
            | "eapply"
            | "lapply"
            | "mapply"
            | "outer"
            | "rapply"
            | "sapply"
            | "sweep"
            | "tapply"
            | "vapply"
    )
}

fn operands(expression: &AnyRExpression) -> Vec<AnyRExpression> {
    match expression {
        AnyRExpression::RCall(call) => argument_values(call).collect(),
        AnyRExpression::RBinaryExpression(binary)
            if binary
                .operator()
                .is_ok_and(|operator| operator.text_trimmed().starts_with('%')) =>
        {
            [binary.left(), binary.right()]
                .into_iter()
                .flatten()
                .collect()
        }
        _ => Vec::new(),
    }
}

fn argument_values(call: &RCall) -> impl Iterator<Item = AnyRExpression> {
    call.arguments().into_iter().flat_map(|arguments| {
        arguments
            .items()
            .iter()
            .filter_map(|argument| argument.ok()?.value())
            .collect::<Vec<_>>()
    })
}

fn parameter_names(function: &RFunctionDefinition) -> Vec<String> {
    function
        .parameters()
        .into_iter()
        .flat_map(|parameters| {
            parameters
                .items()
                .iter()
                .filter_map(|parameter| parameter_name(&parameter.ok()?.name().ok()?))
                .collect::<Vec<_>>()
        })
        .collect()
}

fn assigns_outside_the_frame(expression: &AnyRExpression) -> bool {
    matches!(
        expression,
        AnyRExpression::RBinaryExpression(assignment)
            if assignment
                .operator()
                .is_ok_and(|operator| matches!(operator.text_trimmed(), "<<-" | "->>"))
    )
}

fn stored_arguments(call: &CallSite) -> Vec<Option<TextRange>> {
    let (formals, stored): (&[&str], &str) = match call.callee.as_str() {
        "assign" => (
            &["x", "value", "pos", "envir", "inherits", "immediate"],
            "value",
        ),
        "delayedAssign" => (&["x", "value", "eval.env", "assign.env"], "value"),
        "list2env" => (&["x", "envir", "parent"], "x"),
        "options" | "reg.finalizer" => {
            return call
                .arguments
                .iter()
                .map(|argument| argument.span)
                .collect();
        }
        _ => return Vec::new(),
    };
    matched_arguments(call, formals, &[stored])
        .map(|argument| argument.span)
        .collect()
}

fn environment_arguments(call: &CallSite) -> impl Iterator<Item = &CallArgument> {
    let (formals, environments): (&[&str], &[&str]) = match call.callee.as_str() {
        "assign" => (
            &["x", "value", "pos", "envir", "inherits", "immediate"],
            &["pos", "envir"],
        ),
        "delayedAssign" => (&["x", "value", "eval.env", "assign.env"], &["assign.env"]),
        "makeActiveBinding" => (&["sym", "fun", "env"], &["env"]),
        "list2env" => (&["x", "envir", "parent"], &["envir"]),
        "load" => (&["file", "envir", "verbose"], &["envir"]),
        "local" => (&["expr", "envir"], &["envir"]),
        "sys.source" => (
            &[
                "file",
                "envir",
                "chdir",
                "keep.source",
                "keep.parse.data",
                "toplevel.env",
            ],
            &["envir"],
        ),
        "with" => (&["data", "expr", "..."], &["data"]),
        "rm" | "remove" => (
            &["...", "list", "pos", "envir", "inherits"],
            &["pos", "envir"],
        ),
        _ => (&[], &[]),
    };
    matched_arguments(call, formals, environments)
}

fn matched_arguments<'a>(
    call: &'a CallSite,
    formals: &'static [&'static str],
    wanted: &[&'static str],
) -> impl Iterator<Item = &'a CallArgument> {
    let matched = oak_semantic::arguments::match_arguments(
        call.arguments
            .iter()
            .map(|argument| argument.name.as_deref()),
        formals,
        oak_semantic::arguments::MatchScope::Signature,
    )
    .ok();
    wanted.iter().filter_map(move |environment| {
        let formal = formals.iter().position(|formal| formal == environment)?;
        call.arguments.get(matched.as_ref()?.argument(formal)?)
    })
}

fn assignments(expression: &AnyRExpression) -> Vec<(String, Assigned)> {
    if let AnyRExpression::RForStatement(statement) = expression {
        return statement
            .variable()
            .ok()
            .map(|variable| variable.syntax().text_trimmed().to_string())
            .zip(statement.sequence().ok())
            .map(|(name, value)| {
                let place = Place::EachMember;
                (name, Assigned { value, place })
            })
            .into_iter()
            .collect();
    }
    let placed = modified_name(expression)
        .zip(replacement_value(expression))
        .map(|(name, value)| {
            let place = Place::Member;
            (name, Assigned { value, place })
        });
    names_with_values(expression)
        .into_iter()
        .map(|(name, value)| {
            let place = Place::Whole;
            (name, Assigned { value, place })
        })
        .chain(placed)
        .collect()
}

pub(super) fn names_with_values(expression: &AnyRExpression) -> Vec<(String, AnyRExpression)> {
    match expression {
        AnyRExpression::RBinaryExpression(assignment) => {
            let Ok(operator) = assignment.operator() else {
                return Vec::new();
            };
            let (target, value) = match operator.text_trimmed() {
                "<-" | "=" | "<<-" => (assignment.left(), assignment.right()),
                "->" | "->>" => (assignment.right(), assignment.left()),
                _ => return Vec::new(),
            };
            target
                .ok()
                .and_then(|target| node_name(&target))
                .zip(value.ok())
                .into_iter()
                .collect()
        }
        AnyRExpression::RFunctionDefinition(function) => function
            .parameters()
            .into_iter()
            .flat_map(|parameters| {
                parameters
                    .items()
                    .iter()
                    .filter_map(std::result::Result::ok)
                    .collect::<Vec<_>>()
            })
            .filter_map(|parameter| {
                let name = parameter_name(&parameter.name().ok()?)?;
                Some((name, parameter.default()?.value().ok()?))
            })
            .collect(),
        _ => Vec::new(),
    }
}
