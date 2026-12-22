//! What a condition says about its parts.

use aether_syntax::AnyRExpression;
use aether_syntax::RSyntaxKind;
use biome_rowan::AstPtr;

use crate::semantic_index::SemanticIndex;

/// The parts of `condition` that are all true whenever it is true: both sides of
/// `&&` and the inside of parentheses, down to expressions of any other kind.
///
/// `is_base` says whether a name with no definition in this file is base R's. A
/// redefined `&&` or `(` promises nothing about its operands.
pub fn implied_by(
    condition: &AnyRExpression,
    index: &SemanticIndex,
    is_base: &impl Fn(&str) -> bool,
) -> Vec<AnyRExpression> {
    let mut implied = Vec::new();
    collect(condition, index, is_base, &mut implied);
    implied
}

fn collect(
    condition: &AnyRExpression,
    index: &SemanticIndex,
    is_base: &impl Fn(&str) -> bool,
    implied: &mut Vec<AnyRExpression>,
) {
    let (name, parts) = match condition {
        AnyRExpression::RParenthesizedExpression(parentheses) => ("(", vec![parentheses.body()]),
        AnyRExpression::RBinaryExpression(binary)
            if binary
                .operator()
                .is_ok_and(|operator| operator.kind() == RSyntaxKind::AND2) =>
        {
            ("&&", vec![binary.left(), binary.right()])
        },
        _ => {
            implied.push(condition.clone());
            return;
        },
    };
    if !is_base(name) || is_redefined(condition, index) {
        return;
    }
    for part in parts.into_iter().flatten() {
        collect(&part, index, is_base, implied);
    }
}

fn is_redefined(expression: &AnyRExpression, index: &SemanticIndex) -> bool {
    let node = AstPtr::new(expression);
    let use_site = index
        .calls()
        .iter()
        .find(|call| call.node == node)
        .and_then(|call| Some((call.scope, call.use_id?)));
    // A condition that is never evaluated has no call.
    use_site.is_none_or(|(scope, use_id)| {
        index.reaching_definitions(scope, use_id).next().is_some()
    })
}
