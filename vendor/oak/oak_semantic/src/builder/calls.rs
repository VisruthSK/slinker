//! Records every function call: `f(x)`, and the calls R makes for operators,
//! subsetting, extraction, replacement and control forms. A call that looks its
//! function up by name is also a use of that name.

use aether_syntax::AnyRExpression;
use aether_syntax::AnyRValue;
use aether_syntax::RBinaryExpression;
use aether_syntax::RCall;
use aether_syntax::RSyntaxToken;
use biome_rowan::AstNode;
use biome_rowan::AstPtr;
use biome_rowan::AstSeparatedList;
use biome_rowan::TextRange;

use super::is_right_assignment;
use super::SemanticIndexBuilder;
use crate::literal::string_value;
use crate::names::RIdentifierExt;
use crate::resolver::ImportsResolver;
use crate::semantic_index::Call;
use crate::semantic_index::CallKind;
use crate::semantic_index::UseId;

impl<R: ImportsResolver> SemanticIndexBuilder<R> {
    /// Record the call `expr` itself makes, if it is one of these forms.
    /// Assignments are recorded by [`Self::record_replacement_calls()`].
    pub(super) fn record_call(&mut self, expr: &AnyRExpression) {
        if let AnyRExpression::RCall(call) = expr {
            self.record_function_call(expr, call);
            return;
        }
        let Some(function) = function_token(expr) else {
            return;
        };
        let kind = match expr {
            AnyRExpression::RIfStatement(_) |
            AnyRExpression::RForStatement(_) |
            AnyRExpression::RWhileStatement(_) |
            AnyRExpression::RRepeatStatement(_) |
            AnyRExpression::RBracedStatements(_) |
            AnyRExpression::RParenthesizedExpression(_) => CallKind::Control,
            _ => CallKind::Operation,
        };
        let use_id = self.use_callee(function.text_trimmed(), function.text_trimmed_range());
        self.push_call(kind, Some(use_id), expr);
    }

    fn record_function_call(&mut self, expr: &AnyRExpression, call: &RCall) {
        let use_id = match call.function() {
            Ok(AnyRExpression::RIdentifier(callee)) => Some(self.use_callee(
                &callee.name_text(),
                callee.syntax().text_trimmed_range(),
            )),
            // R turns `"f"(x)` into `f(x)` when it parses it.
            Ok(AnyRExpression::AnyRValue(AnyRValue::RStringValue(callee))) => {
                string_value(&callee)
                    .map(|name| self.use_callee(&name, callee.syntax().text_trimmed_range()))
            },
            _ => None,
        };
        self.push_call(CallKind::Function, use_id, expr);
    }

    /// Record the replacement functions an assignment calls. For example,
    /// `names(x$a)[1] <- v` calls `[<-`, `names<-` and `$<-`.
    pub(super) fn record_replacement_calls(&mut self, assignment: &RBinaryExpression) {
        let target = if is_right_assignment(assignment) {
            assignment.right()
        } else {
            assignment.left()
        };
        let mut target = target.ok();
        while let Some(current) = target.take() {
            let object = match &current {
                AnyRExpression::RSubset(subset) => subset.function().ok(),
                AnyRExpression::RSubset2(subset) => subset.function().ok(),
                AnyRExpression::RExtractExpression(extract) => extract.left().ok(),
                AnyRExpression::RCall(call) => call
                    .arguments()
                    .ok()
                    .and_then(|arguments| arguments.items().iter().find_map(|item| item.ok()))
                    .and_then(|argument| argument.value()),
                _ => return,
            };
            let use_id = match &current {
                AnyRExpression::RCall(call) => match call.function() {
                    Ok(AnyRExpression::RIdentifier(callee)) => Some(self.use_replacement(
                        &callee.name_text(),
                        callee.syntax().text_trimmed_range(),
                    )),
                    Ok(AnyRExpression::AnyRValue(AnyRValue::RStringValue(callee))) => {
                        let Some(name) = string_value(&callee) else {
                            return;
                        };
                        Some(self.use_replacement(&name, callee.syntax().text_trimmed_range()))
                    },
                    Ok(AnyRExpression::RNamespaceExpression(callee)) => {
                        self.record_namespace_access(&callee, "<-");
                        None
                    },
                    _ => return,
                },
                _ => {
                    let Some(function) = function_token(&current) else {
                        return;
                    };
                    Some(
                        self.use_replacement(
                            function.text_trimmed(),
                            function.text_trimmed_range(),
                        ),
                    )
                },
            };
            self.push_call(CallKind::Operation, use_id, &current);
            target = object;
        }
    }

    fn use_replacement(&mut self, name: &str, range: TextRange) -> UseId {
        self.use_callee(&format!("{name}<-"), range)
    }

    fn use_callee(&mut self, name: &str, range: TextRange) -> UseId {
        let use_id = self.walk.uses[self.current_scope].next_id();
        self.add_use(name, range);
        use_id
    }

    fn push_call(&mut self, kind: CallKind, use_id: Option<UseId>, expr: &AnyRExpression) {
        self.walk.calls.push(Call {
            kind,
            scope: self.current_scope,
            use_id,
            node: AstPtr::new(expr),
        });
    }
}

/// The token that names the function R calls for this syntax, such as the `[` of
/// `x[i]`.
fn function_token(expr: &AnyRExpression) -> Option<RSyntaxToken> {
    match expr {
        AnyRExpression::RIfStatement(_) |
        AnyRExpression::RForStatement(_) |
        AnyRExpression::RWhileStatement(_) |
        AnyRExpression::RRepeatStatement(_) |
        AnyRExpression::RBracedStatements(_) |
        AnyRExpression::RParenthesizedExpression(_) => expr.syntax().first_token(),
        AnyRExpression::RBinaryExpression(binary) => binary.operator().ok(),
        AnyRExpression::RUnaryExpression(unary) => unary.operator().ok(),
        AnyRExpression::RExtractExpression(extract) => extract.operator().ok(),
        AnyRExpression::RSubset(subset) => subset.arguments().ok()?.l_brack_token().ok(),
        AnyRExpression::RSubset2(subset) => subset.arguments().ok()?.l_brack2_token().ok(),
        _ => None,
    }
}
