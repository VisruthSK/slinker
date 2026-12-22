//! Records every function call: `f(x)`, and the calls R makes for operators,
//! subsetting, extraction, replacement and control forms. A call that looks its
//! function up by name is also a use of that name.

use aether_syntax::AnyRExpression;
use aether_syntax::AnyRValue;
use aether_syntax::RBinaryExpression;
use aether_syntax::RCall;
use aether_syntax::RSyntaxNode;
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
        let Some((name, kind, range)) = (match expr {
            AnyRExpression::RIfStatement(_) => control("if", expr),
            AnyRExpression::RForStatement(_) => control("for", expr),
            AnyRExpression::RWhileStatement(_) => control("while", expr),
            AnyRExpression::RRepeatStatement(_) => control("repeat", expr),
            AnyRExpression::RBracedStatements(_) => control("{", expr),
            AnyRExpression::RParenthesizedExpression(_) => control("(", expr),
            AnyRExpression::RBinaryExpression(binary) => operation(binary.operator().ok()),
            AnyRExpression::RUnaryExpression(unary) => operation(unary.operator().ok()),
            _ => accessor(expr).map(|(name, range)| (name, CallKind::Operation, range)),
        }) else {
            return;
        };
        self.push_named_call(&name, kind, range, expr);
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
            let (function, object) = match &current {
                AnyRExpression::RSubset(subset) => (accessor(&current), subset.function().ok()),
                AnyRExpression::RSubset2(subset) => (accessor(&current), subset.function().ok()),
                AnyRExpression::RExtractExpression(extract) => {
                    (accessor(&current), extract.left().ok())
                },
                AnyRExpression::RCall(call) => {
                    let object = call
                        .arguments()
                        .ok()
                        .and_then(|arguments| arguments.items().iter().find_map(|item| item.ok()))
                        .and_then(|argument| argument.value());
                    let function = match call.function() {
                        Ok(AnyRExpression::RIdentifier(callee)) => {
                            Some((callee.name_text(), callee.syntax().text_trimmed_range()))
                        },
                        Ok(AnyRExpression::AnyRValue(AnyRValue::RStringValue(callee))) => {
                            string_value(&callee)
                                .map(|name| (name, callee.syntax().text_trimmed_range()))
                        },
                        Ok(AnyRExpression::RNamespaceExpression(callee)) => {
                            self.record_namespace_access(&callee, "<-");
                            self.push_call(CallKind::Operation, None, &current);
                            target = object;
                            continue;
                        },
                        _ => None,
                    };
                    (function, object)
                },
                _ => return,
            };
            let Some((name, range)) = function else {
                return;
            };
            self.push_named_call(
                &format!("{name}<-"),
                CallKind::Operation,
                range,
                &current,
            );
            target = object;
        }
    }

    fn push_named_call(
        &mut self,
        name: &str,
        kind: CallKind,
        range: TextRange,
        expr: &AnyRExpression,
    ) {
        let use_id = self.use_callee(name, range);
        self.push_call(kind, Some(use_id), expr);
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

fn control(name: &str, expr: &AnyRExpression) -> Option<(String, CallKind, TextRange)> {
    let range = first_token(expr.syntax())?;
    Some((name.to_string(), CallKind::Control, range))
}

fn operation(operator: Option<RSyntaxToken>) -> Option<(String, CallKind, TextRange)> {
    let operator = operator?;
    let name = operator.text_trimmed().to_string();
    Some((name, CallKind::Operation, operator.text_trimmed_range()))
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
