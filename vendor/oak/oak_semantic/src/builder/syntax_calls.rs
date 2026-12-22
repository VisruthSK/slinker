//! Records the function calls R makes for syntax other than `f(x)`: operators,
//! subsetting, extraction, replacement and control forms. Each one looks its
//! function up by name, so it is a use of that name.

use aether_syntax::AnyRExpression;
use aether_syntax::RBinaryExpression;
use aether_syntax::RSyntaxNode;
use aether_syntax::RSyntaxToken;
use biome_rowan::AstNode;
use biome_rowan::AstPtr;
use biome_rowan::AstSeparatedList;
use biome_rowan::TextRange;
use oak_core::syntax_ext::RIdentifierExt;

use super::is_right_assignment;
use super::SemanticIndexBuilder;
use crate::resolver::ImportsResolver;
use crate::semantic_index::SyntaxCall;
use crate::semantic_index::SyntaxCallKind;

impl<R: ImportsResolver> SemanticIndexBuilder<R> {
    /// Record the call `expr` itself makes, if it is one of these forms.
    /// Assignments are recorded by [`Self::record_replacement_calls()`].
    pub(super) fn record_syntax_call(&mut self, expr: &AnyRExpression) {
        let Some((name, kind, range)) = (match expr {
            AnyRExpression::RIfStatement(_) => control("if", expr),
            AnyRExpression::RForStatement(_) => control("for", expr),
            AnyRExpression::RWhileStatement(_) => control("while", expr),
            AnyRExpression::RRepeatStatement(_) => control("repeat", expr),
            AnyRExpression::RBracedStatements(_) => control("{", expr),
            AnyRExpression::RParenthesizedExpression(_) => control("(", expr),
            AnyRExpression::RBinaryExpression(binary) => operation(binary.operator().ok()),
            AnyRExpression::RUnaryExpression(unary) => operation(unary.operator().ok()),
            _ => accessor(expr).map(|(name, range)| (name, SyntaxCallKind::Operation, range)),
        }) else {
            return;
        };
        self.push_syntax_call(&name, kind, range, expr);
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
            let (function, object) = match &current {
                AnyRExpression::RSubset(subset) => (accessor(&current), subset.function().ok()),
                AnyRExpression::RSubset2(subset) => (accessor(&current), subset.function().ok()),
                AnyRExpression::RExtractExpression(extract) => {
                    (accessor(&current), extract.left().ok())
                },
                AnyRExpression::RCall(call) => {
                    let Ok(AnyRExpression::RIdentifier(callee)) = call.function() else {
                        return;
                    };
                    let object = call
                        .arguments()
                        .ok()
                        .and_then(|arguments| arguments.items().iter().find_map(|item| item.ok()))
                        .and_then(|argument| argument.value());
                    let range = callee.syntax().text_trimmed_range();
                    (Some((callee.name_text(), range)), object)
                },
                _ => return,
            };
            let Some((name, range)) = function else {
                return;
            };
            self.push_syntax_call(
                &format!("{name}<-"),
                SyntaxCallKind::Operation,
                range,
                &current,
            );
            target = object;
        }
    }

    fn push_syntax_call(
        &mut self,
        name: &str,
        kind: SyntaxCallKind,
        range: TextRange,
        expr: &AnyRExpression,
    ) {
        let use_id = self.walk.uses[self.current_scope].next_id();
        self.add_use(name, range);
        self.walk.syntax_calls.push(SyntaxCall {
            kind,
            scope: self.current_scope,
            use_id,
            node: AstPtr::new(expr),
        });
    }
}

fn control(name: &str, expr: &AnyRExpression) -> Option<(String, SyntaxCallKind, TextRange)> {
    let range = first_token(expr.syntax())?;
    Some((name.to_string(), SyntaxCallKind::Control, range))
}

fn operation(operator: Option<RSyntaxToken>) -> Option<(String, SyntaxCallKind, TextRange)> {
    let operator = operator?;
    let name = operator.text_trimmed().to_string();
    Some((name, SyntaxCallKind::Operation, operator.text_trimmed_range()))
}

/// The function that reads part of an object, and where it is written.
fn accessor(expr: &AnyRExpression) -> Option<(String, TextRange)> {
    match expr {
        AnyRExpression::RSubset(subset) => Some((
            "[".to_string(),
            first_token(subset.arguments().ok()?.syntax())?,
        )),
        AnyRExpression::RSubset2(subset) => Some((
            "[[".to_string(),
            first_token(subset.arguments().ok()?.syntax())?,
        )),
        AnyRExpression::RExtractExpression(extract) => {
            let operator = extract.operator().ok()?;
            Some((
                operator.text_trimmed().to_string(),
                operator.text_trimmed_range(),
            ))
        },
        _ => None,
    }
}

fn first_token(node: &RSyntaxNode) -> Option<TextRange> {
    Some(node.first_token()?.text_trimmed_range())
}
