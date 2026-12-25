use super::ast_span;
use super::declarations::{callable_name, literal_strings};
use crate::syntax::facts::QuotedName;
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

fn literal_name(call: &RCall) -> Option<String> {
    let first = call
        .arguments()
        .ok()?
        .items()
        .iter()
        .find_map(|argument| argument.ok()?.value())?;
    literal_strings(&[first])?.pop()
}
