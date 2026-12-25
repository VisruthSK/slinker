use super::census::{node_name, parameter_name};
use super::enclosures::modified_name;
use super::{OakParseContext, ast_span, is_base_call};
use crate::syntax::facts::{
    CallArgument, CallSite, Calls, SemanticIssue, SemanticIssueKind, StaticArg,
};
use air_r_syntax::AnyRExpression;
use biome_rowan::AstSeparatedList;
use std::collections::BTreeSet;

pub(super) fn caller_frame_writes(
    expressions: &[AnyRExpression],
    calls: &Calls,
    context: &OakParseContext,
) -> Vec<SemanticIssue> {
    let is_parent_frame = |span| {
        calls
            .spanning(span)
            .is_some_and(|call| call.callee == "parent.frame" && is_base_call(context, call))
    };
    let holders = expressions
        .iter()
        .flat_map(names_with_values)
        .filter(|(_, value)| is_parent_frame(ast_span(value)))
        .map(|(name, _)| name)
        .collect::<BTreeSet<_>>();
    let is_caller_frame = |argument: &CallArgument| {
        argument.span.is_some_and(is_parent_frame)
            || matches!(&argument.value, Some(StaticArg::Symbol(name)) if holders.contains(name.as_str()))
    };
    let issue = |operation: &str, span| SemanticIssue {
        kind: SemanticIssueKind::UnsupportedControl,
        message: format!("{operation} changes its caller's variables through parent.frame()"),
        span: Some(span),
    };
    let written = calls
        .iter()
        .filter(|call| is_base_call(context, call))
        .filter(|call| environment_arguments(call).any(is_caller_frame))
        .map(|call| issue(&format!("{}()", call.callee), call.span));
    let modified = expressions
        .iter()
        .filter(|expression| modified_name(expression).is_some_and(|name| holders.contains(&name)))
        .map(|expression| issue("an assignment", ast_span(expression)));
    written.chain(modified).collect()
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

fn names_with_values(expression: &AnyRExpression) -> Vec<(String, AnyRExpression)> {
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
