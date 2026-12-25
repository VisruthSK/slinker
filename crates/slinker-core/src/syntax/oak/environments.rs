use super::census::{
    argument_name, node_name, parameter_name, statement_expressions, static_arg_of,
};
use super::declarations::{declaration_call, literal_strings};
use super::enclosures::{modified_name, replaced_object, replacement_target, replacement_value};
use super::{OakParseContext, ast_span, is_base_call, outer_function};
use crate::package::Atom;
use crate::syntax::facts::{
    CallArgument, CallId, CallSite, CalleeKind, Calls, DefaultEnvironment, EnvironmentFlows,
    EnvironmentOrigins, HandedEnvironment, PassedEnvironment, SemanticIssue, SemanticIssueKind,
    StaticArg, ValuePart, WrittenEnvironment,
};
use air_r_syntax::{AnyRExpression, RArgument, RCall, RFunctionDefinition};
use biome_rowan::{AstNode, AstSeparatedList};
use std::collections::{BTreeMap, BTreeSet, HashSet};

pub(super) struct Environments<'a> {
    calls: &'a Calls,
    context: &'a OakParseContext,
    assigned: BTreeMap<String, Vec<Assigned>>,
    parameters: BTreeSet<String>,
    defaults: BTreeMap<String, AnyRExpression>,
    nested_parameters: BTreeSet<String>,
    passed_to_nested: EnvironmentOrigins,
    members_passed_to_nested: EnvironmentOrigins,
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

#[derive(Default)]
struct Visited {
    names: BTreeSet<(String, ValuePart)>,
    calls: HashSet<(CallId, ValuePart)>,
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
        environments.members_passed_to_nested =
            environments.arguments_of_nested_functions(expressions, ValuePart::Member);

        let mut issues = Vec::new();
        let mut flows = EnvironmentFlows::default();
        for expression in expressions {
            for written in environments.written_by(expression) {
                if written.origins.is_caller {
                    issues.push(SemanticIssue {
                        kind: SemanticIssueKind::UnsupportedControl,
                        message: format!("`{}` changes its caller's variables", written.operation),
                        span: Some(written.span),
                    });
                }
                flows.written.push(written);
            }
            flows.passed.extend(environments.passed_by(expression));
            flows.handed.extend(environments.handed_by(expression));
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
            passed.is_caller = true;
            passed.is_own = false;
        }
        passed
    }

    fn of(&self, expression: &AnyRExpression) -> EnvironmentOrigins {
        self.of_part(expression, ValuePart::Whole)
    }

    fn of_part(&self, expression: &AnyRExpression, part: ValuePart) -> EnvironmentOrigins {
        let mut origins = EnvironmentOrigins::default();
        self.trace(expression, part, &mut Visited::default(), &mut origins);
        origins
    }

    fn of_result(&self, body: &AnyRExpression, part: ValuePart) -> EnvironmentOrigins {
        let mut origins = self.of_part(body, part);
        for call in body.syntax().descendants().filter_map(RCall::cast) {
            let returns = call
                .function()
                .ok()
                .and_then(|function| node_name(&function))
                .is_some_and(|name| name == "return");
            if returns {
                for value in argument_values(&call) {
                    origins.extend(self.of_part(&value, part));
                }
            }
        }
        origins
    }

    fn trace(
        &self,
        expression: &AnyRExpression,
        part: ValuePart,
        visited: &mut Visited,
        origins: &mut EnvironmentOrigins,
    ) {
        match expression {
            AnyRExpression::RIdentifier(_) => {
                if let Some(name) = node_name(expression) {
                    self.trace_name(name, part, visited, origins);
                }
            }
            AnyRExpression::RDots(_) | AnyRExpression::RDotDotI(_) => {
                self.trace_name("...".to_owned(), part, visited, origins);
            }
            AnyRExpression::RParenthesizedExpression(inner) => {
                if let Ok(inner) = inner.body() {
                    self.trace(&inner, part, visited, origins);
                }
            }
            AnyRExpression::RBracedStatements(block) => {
                if let Some(last) = statement_expressions(&block.statements()).last() {
                    self.trace(&last, part, visited, origins);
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
                    self.trace(&branch, part, visited, origins);
                }
            }
            AnyRExpression::RBinaryExpression(binary) => {
                if let Some((_, value)) = names_with_values(expression).pop() {
                    self.trace(&value, part, visited, origins);
                } else if binary
                    .operator()
                    .is_ok_and(|operator| operator.text_trimmed() == "%||%")
                {
                    for operand in [binary.left(), binary.right()].into_iter().flatten() {
                        self.trace(&operand, part, visited, origins);
                    }
                }
            }
            AnyRExpression::RExtractExpression(_)
            | AnyRExpression::RSubset(_)
            | AnyRExpression::RSubset2(_) => {
                if let Some(object) = replaced_object(expression) {
                    self.trace(&object, ValuePart::Member, visited, origins);
                }
            }
            AnyRExpression::RCall(call) => self.trace_call(call, part, visited, origins),
            _ => {}
        }
    }

    fn trace_name(
        &self,
        name: String,
        part: ValuePart,
        visited: &mut Visited,
        origins: &mut EnvironmentOrigins,
    ) {
        if !visited.names.insert((name.clone(), part)) {
            return;
        }
        for assigned in self.assigned.get(&name).into_iter().flatten() {
            match (assigned.place, part) {
                (Place::Whole, _) => self.trace(&assigned.value, part, visited, origins),
                (Place::Member, ValuePart::Whole) => {}
                (Place::Member, ValuePart::Member) => {
                    self.trace(&assigned.value, ValuePart::Whole, visited, origins);
                    self.trace(&assigned.value, ValuePart::Member, visited, origins);
                }
                (Place::EachMember, _) => {
                    self.trace(&assigned.value, ValuePart::Member, visited, origins);
                }
            }
        }
        if part == ValuePart::Whole && name == ".GlobalEnv" {
            origins.is_global = true;
        }
        if self.nested_parameters.contains(&name) {
            origins.extend(match part {
                ValuePart::Whole => self.passed_to_nested.clone(),
                ValuePart::Member => self.members_passed_to_nested.clone(),
            });
        }
        if let Some(default) = self.defaults.get(&name) {
            let mut used = EnvironmentOrigins::default();
            self.trace(default, part, visited, &mut used);
            origins.is_own |= used.is_own;
        }
        if self.parameters.contains(&name) {
            origins.add_parameter(Atom::from(name), part);
        }
    }

    fn trace_call(
        &self,
        call: &RCall,
        part: ValuePart,
        visited: &mut Visited,
        origins: &mut EnvironmentOrigins,
    ) {
        let Some(site) = self.calls.spanning(ast_span(call)) else {
            return;
        };
        let values = argument_values(call).collect::<Vec<_>>();
        if site.callee == "setNames" {
            for value in &values {
                self.trace(value, part, visited, origins);
            }
        }
        if !is_base_call(self.context, site) {
            origins.calls.push((site.id(), part));
            return;
        }
        if !visited.calls.insert((site.id(), part)) {
            return;
        }
        if applies_a_function(&site.callee)
            && self
                .applied_base_function(call, &site.callee)
                .is_some_and(|name| returns_a_frame(&name))
        {
            origins.is_caller = true;
            return;
        }
        match (site.callee.as_str(), part) {
            ("append" | "c" | "list" | "pairlist", ValuePart::Member) => {
                for value in &values {
                    self.trace(value, ValuePart::Whole, visited, origins);
                    self.trace(value, ValuePart::Member, visited, origins);
                }
            }
            ("parent.frame", ValuePart::Whole) | ("sys.frames", _) => origins.is_caller = true,
            ("environment", ValuePart::Whole) if values.is_empty() => origins.is_own = true,
            ("globalenv", ValuePart::Whole) => origins.is_global = true,
            ("sys.frame", ValuePart::Whole) => match values.first() {
                Some(value) if value.syntax().text_trimmed() == "sys.nframe()" => {
                    origins.is_own = true;
                }
                Some(value) if value.syntax().text_trimmed() != "0" => {
                    origins.is_caller = true;
                }
                _ => origins.is_global = true,
            },
            ("as.environment" | "pos.to.env", ValuePart::Whole) => {
                if let Some(value) = values.first() {
                    if matches!(value, AnyRExpression::AnyRValue(_)) {
                        origins.is_global = true;
                    } else {
                        self.trace(value, part, visited, origins);
                    }
                }
            }
            ("parent.env", ValuePart::Whole) => {
                origins.is_caller |=
                    is_nested(call) || !values.first().is_some_and(encloses_in_the_namespace);
            }
            ("as.list", ValuePart::Member) => {
                for value in &values {
                    self.trace(value, part, visited, origins);
                }
            }
            ("dynGet" | "get" | "get0", _) => {
                if let Some(StaticArg::String(name)) = values.first().and_then(static_arg_of) {
                    self.trace_name(name.as_str().to_owned(), part, visited, origins);
                }
            }
            ("mget", ValuePart::Member) => {
                for name in values.first().and_then(literal_names).unwrap_or_default() {
                    self.trace_name(name.clone(), ValuePart::Whole, visited, origins);
                    self.trace_name(name, ValuePart::Member, visited, origins);
                }
            }
            ("attr", ValuePart::Whole)
                if values.iter().skip(1).any(|value| {
                    static_arg_of(value) == Some(StaticArg::String(".Environment".into()))
                }) =>
            {
                origins.is_caller = true;
            }
            ("eval" | "eval.parent" | "evalq" | "local", _) => {
                if let Some(value) = values.first() {
                    self.trace(value, part, visited, origins);
                }
            }
            (
                "force"
                | "identity"
                | "invisible"
                | "rev"
                | "structure"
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
                    self.trace(value, part, visited, origins);
                }
            }
            ("append" | "as.list" | "c" | "list" | "mget" | "pairlist", ValuePart::Whole) => {}
            (name, _) if returns_a_frame(name) || returns_no_argument(name) => {}
            _ => {
                for value in &values {
                    self.trace(value, ValuePart::Whole, visited, origins);
                    self.trace(value, ValuePart::Member, visited, origins);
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
                        is_caller: found.is_caller,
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

    fn handed_by(&self, expression: &AnyRExpression) -> Option<HandedEnvironment> {
        let AnyRExpression::RCall(call) = expression else {
            return None;
        };
        let function = call.function().ok()?;
        let is_named = matches!(
            function,
            AnyRExpression::RIdentifier(_) | AnyRExpression::RNamespaceExpression(_)
        );
        if is_named || is_function_literal(&function) {
            return None;
        }
        let mut origins = EnvironmentOrigins::default();
        for value in argument_values(call) {
            origins.extend(self.of_part(&value, ValuePart::Whole));
            origins.extend(self.of_part(&value, ValuePart::Member));
        }
        (!origins.is_empty()).then(|| HandedEnvironment {
            function: function
                .syntax()
                .text_trimmed()
                .to_string()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .into(),
            span: ast_span(expression),
            origins,
        })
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

fn returns_no_argument(name: &str) -> bool {
    name.starts_with("is.")
        || matches!(
            name,
            "all"
                | "all.equal"
                | "any"
                | "anyNA"
                | "as.character"
                | "as.integer"
                | "as.logical"
                | "as.numeric"
                | "basename"
                | "cat"
                | "class"
                | "deparse"
                | "deparse1"
                | "dirname"
                | "environmentName"
                | "exists"
                | "file.path"
                | "format"
                | "grepl"
                | "gsub"
                | "identical"
                | "inherits"
                | "isFALSE"
                | "isTRUE"
                | "length"
                | "lengths"
                | "ls"
                | "make.names"
                | "match"
                | "match.arg"
                | "match.call"
                | "match.fun"
                | "message"
                | "missing"
                | "mode"
                | "names"
                | "nchar"
                | "ncol"
                | "new.env"
                | "nrow"
                | "objects"
                | "paste"
                | "paste0"
                | "quote"
                | "rm"
                | "seq_along"
                | "seq_len"
                | "sprintf"
                | "startsWith"
                | "stop"
                | "sub"
                | "substitute"
                | "sys.call"
                | "sys.function"
                | "toString"
                | "tolower"
                | "toupper"
                | "typeof"
                | "vapply"
                | "warning"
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
    let matched = oak_semantic::arguments::match_arguments(
        call.arguments
            .iter()
            .map(|argument| argument.name.as_deref()),
        formals,
        oak_semantic::arguments::MatchScope::Signature,
    )
    .ok();
    environments.iter().filter_map(move |environment| {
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
