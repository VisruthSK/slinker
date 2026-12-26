use super::ast_span;
use super::context::OakParseContext;
use super::declarations::{callable_name, literal_strings, sole_positional_argument};
use super::proofs::is_base_call;
use crate::syntax::facts::{Calls, FixedNames, QuotedName};
use crate::syntax::source::TextRange;
use air_r_syntax::{AnyRExpression, RCall};
use biome_rowan::{AstNode, AstSeparatedList};
use oak_semantic::ScopeId;
use oak_semantic::semantic_index::SemanticIndex;

pub(super) fn quoted_local_calls(
    index: &SemanticIndex,
    expressions: &[AnyRExpression],
    quoted_names: &[QuotedName],
) -> Vec<TextRange> {
    let is_local = |name: &str, scope: ScopeId| {
        index
            .resolve(name, scope)
            .is_some_and(|(owner, _, _)| index.scope(owner).parent().is_some())
    };
    let scope_of = |expression: &AnyRExpression| {
        index
            .scope_at(expression.syntax().text_trimmed_range().start())
            .0
    };
    let names_local_function = |range: TextRange, scope| {
        quoted_names.iter().any(|quoted| {
            quoted.package.is_none()
                && range.contains_range(quoted.span)
                && is_local(quoted.name.as_str(), scope)
        })
    };
    expressions
        .iter()
        .filter(|expression| match expression {
            AnyRExpression::RCall(call) => {
                let scope = scope_of(expression);
                let Ok(callee) = call.function() else {
                    return false;
                };
                names_local_function(ast_span(&callee), scope)
                    || match callable_name(&callee) {
                        Some(builder) if builder.name.as_str() == "as.call" => {
                            names_local_function(ast_span(*expression), scope)
                        }
                        Some(builder)
                            if matches!(
                                builder.name.as_str(),
                                "call" | "as.name" | "as.symbol"
                            ) =>
                        {
                            literal_name(call).is_some_and(|name| is_local(&name, scope))
                        }
                        _ => false,
                    }
            }
            AnyRExpression::RBinaryExpression(binary) => binary.operator().is_ok_and(|operator| {
                let name = operator.text_trimmed();
                name.starts_with('%') && is_local(name, scope_of(expression))
            }),
            _ => false,
        })
        .map(ast_span)
        .collect()
}

pub(super) fn own_argument_captures(
    context: &OakParseContext,
    index: &SemanticIndex,
    expressions: &[AnyRExpression],
    fixed_names: &FixedNames,
    calls: &Calls,
) -> Vec<TextRange> {
    let is_base = |expression: &AnyRExpression, name: &str| {
        calls
            .spanning(ast_span(expression))
            .is_some_and(|call| call.callee == name && is_base_call(context, call))
    };
    let evaluates_to_base = |callee: &AnyRExpression, name: &str| {
        let scope = index
            .scope_at(callee.syntax().text_trimmed_range().start())
            .0;
        callable_name(callee)
            .is_some_and(|callable| callable.package.is_none() && callable.name.as_str() == name)
            && context.resolves_to_base(name)
            && index.resolve(name, scope).is_none()
            && fixed_names.contains(name)
    };
    let captures_dots = |evaluation: &AnyRExpression| -> Option<bool> {
        let substitution = sole_positional_argument(evaluation.as_r_call()?)?;
        let list = sole_positional_argument(substitution.as_r_call()?)?;
        let list = list.as_r_call()?;
        let captured = sole_positional_argument(list)?;
        Some(
            is_base(evaluation, "eval")
                && is_base(&substitution, "substitute")
                && evaluates_to_base(&list.function().ok()?, "alist")
                && captured.syntax().text_trimmed() == "...",
        )
    };
    expressions
        .iter()
        .filter(|expression| captures_dots(expression) == Some(true))
        .map(ast_span)
        .collect()
}

fn literal_name(call: &RCall) -> Option<String> {
    let first = call
        .arguments()
        .ok()?
        .items()
        .iter()
        .find_map(|argument| argument.ok()?.value())?;
    literal_strings(&[first])?.pop()
}
