use super::census::{IfRegion, node_name, node_range, statement_expressions};
use super::context::OakParseContext;
use super::enclosures::call_name;
use super::proofs::is_base_call;
use super::{lexical_binding, lexical_scope};
use crate::syntax::facts::{
    BindingDeclaration, CallSite, Calls, DeclaredDomain, FixedNames, LexicalBindingId, StaticArg,
};
use crate::syntax::source::TextRange;
use air_r_syntax::{AnyRExpression, RBinaryExpression, RSubset2, RSyntaxKind};
use biome_rowan::{AstNode, AstSeparatedList};
use oak_semantic::semantic_index::SemanticIndex;

pub(super) fn mark_checked_functions(
    context: &OakParseContext,
    index: &SemanticIndex,
    expressions: &[AnyRExpression],
    if_regions: &[IfRegion],
    fixed_names: &FixedNames,
    declarations: &[BindingDeclaration],
    calls: &mut Calls,
) -> Vec<TextRange> {
    let mut checks = Checks {
        context,
        index,
        calls,
        found: Vec::new(),
        unloaded: Vec::new(),
    };
    for region in if_regions {
        checks.in_branches(region);
    }
    for expression in expressions {
        match expression {
            AnyRExpression::RBinaryExpression(binary) => checks.in_right_operand(binary),
            AnyRExpression::RBracedStatements(_) => {
                checks.after_statements(expression, if_regions);
            }
            _ => {}
        }
    }
    let searches = checks.library_searches_after_unloaded(fixed_names);
    let members = checks.members_declared_as_functions(expressions, fixed_names, declarations);
    let found = checks.found;
    for argument in calls.arguments_mut() {
        let Some(span) = argument.span else {
            continue;
        };
        let is_checked = argument.binding.as_ref().is_some_and(|binding| {
            fixed_names.contains(&binding.name)
                && found
                    .iter()
                    .any(|check| check.holds_in.contains_range(span) && check.binding == *binding)
        });
        argument.is_checked_function =
            !is_masked(index, span) && (is_checked || members.contains(&span));
    }
    searches
}

struct Check {
    binding: LexicalBindingId,
    holds_in: TextRange,
}

struct Checks<'a> {
    context: &'a OakParseContext,
    index: &'a SemanticIndex,
    calls: &'a Calls,
    found: Vec<Check>,
    unloaded: Vec<Check>,
}

impl<'a> Checks<'a> {
    fn in_branches(&mut self, region: &IfRegion) {
        if !self.is_base_syntax("if", &region.condition) {
            return;
        }
        self.when(&region.condition, true, region.then_branch);
        if let Some(else_branch) = region.else_branch {
            self.when(&region.condition, false, else_branch);
        }
    }

    fn in_right_operand(&mut self, binary: &RBinaryExpression) {
        let (Ok(left), Ok(operator), Ok(right)) =
            (binary.left(), binary.operator(), binary.right())
        else {
            return;
        };
        let (name, truth) = match operator.kind() {
            RSyntaxKind::AND2 => ("&&", true),
            RSyntaxKind::OR2 => ("||", false),
            _ => return,
        };
        if self.is_base_syntax(name, &left) {
            self.when(&left, truth, node_range(&right));
        }
    }

    fn after_statements(&mut self, block: &AnyRExpression, if_regions: &[IfRegion]) {
        let AnyRExpression::RBracedStatements(braces) = block else {
            return;
        };
        if !self.is_base_syntax("{", block) {
            return;
        }
        let end = node_range(block).end;
        for statement in statement_expressions(&braces.statements()) {
            let span = node_range(&statement);
            let rest = TextRange::new(span.end, end);
            if let AnyRExpression::RIfStatement(branches) = &statement {
                let Some(region) = branches.condition().ok().and_then(|condition| {
                    let own = node_range(&condition);
                    if_regions
                        .iter()
                        .find(|region| node_range(&region.condition) == own)
                }) else {
                    continue;
                };
                if !self.is_base_syntax("if", &region.condition) {
                    continue;
                }
                if self.never_finishes(&statement_at(&statement, region.then_branch)) {
                    self.when(&region.condition, false, rest);
                }
                if let Some(else_branch) = region.else_branch
                    && self.never_finishes(&statement_at(&statement, else_branch))
                {
                    self.when(&region.condition, true, rest);
                }
            } else if let Some(call) = self.base_call(&statement, &["stopifnot"]) {
                self.asserted(&statement, call, rest);
            }
        }
    }

    fn asserted(&mut self, statement: &AnyRExpression, call: &CallSite, rest: TextRange) {
        let names_an_option = call.arguments.iter().any(|argument| {
            argument
                .name
                .as_deref()
                .is_some_and(|name| ["exprs", "exprObject", "local"].contains(&name))
        });
        if names_an_option {
            return;
        }
        let conditions = statement
            .syntax()
            .descendants()
            .filter_map(AnyRExpression::cast)
            .filter(|part| {
                call.arguments
                    .iter()
                    .any(|argument| argument.span == Some(node_range(part)))
            })
            .collect::<Vec<_>>();
        for condition in conditions {
            self.when(&condition, true, rest);
        }
    }

    fn when(&mut self, condition: &AnyRExpression, truth: bool, holds_in: TextRange) {
        match condition {
            AnyRExpression::RParenthesizedExpression(parentheses) => {
                if self.is_base_syntax("(", condition)
                    && let Ok(body) = parentheses.body()
                {
                    self.when(&body, truth, holds_in);
                }
            }
            AnyRExpression::RUnaryExpression(unary) => {
                if unary
                    .operator()
                    .is_ok_and(|operator| operator.kind() == RSyntaxKind::BANG)
                    && self.is_base_syntax("!", condition)
                    && let Ok(argument) = unary.argument()
                {
                    self.when(&argument, !truth, holds_in);
                }
            }
            AnyRExpression::RBinaryExpression(binary) => {
                let Ok(operator) = binary.operator() else {
                    return;
                };
                let name = match (operator.kind(), truth) {
                    (RSyntaxKind::AND2, true) => "&&",
                    (RSyntaxKind::OR2, false) => "||",
                    _ => return,
                };
                if self.is_base_syntax(name, condition) {
                    for part in [binary.left(), binary.right()].into_iter().flatten() {
                        self.when(&part, truth, holds_in);
                    }
                }
            }
            _ => {
                let (tests, checks): (&[&str], _) = if truth {
                    (&["is.function", "is.primitive"], &mut self.found)
                } else {
                    (&["isNamespaceLoaded"], &mut self.unloaded)
                };
                if let Some(call) = base_call(self.context, self.calls, condition, tests)
                    && let [argument] = &*call.arguments
                    && matches!(argument.value, Some(StaticArg::Symbol(_)))
                    && !is_masked(self.index, call.span)
                    && let Some(binding) = &argument.binding
                {
                    checks.push(Check {
                        binding: binding.clone(),
                        holds_in,
                    });
                }
            }
        }
    }

    fn never_finishes(&self, statement: &Option<AnyRExpression>) -> bool {
        let Some(statement) = statement else {
            return false;
        };
        match statement {
            AnyRExpression::RBracedStatements(braces) => {
                self.is_base_syntax("{", statement)
                    && self.never_finishes(&statement_expressions(&braces.statements()).last())
            }
            AnyRExpression::RCall(call)
                if matches!(call.function(), Ok(AnyRExpression::RIdentifier(_)))
                    && call_name(call).as_deref() == Some("return") =>
            {
                self.is_base_syntax("return", statement)
            }
            _ => self.base_call(statement, &["stop"]).is_some(),
        }
    }

    fn library_searches_after_unloaded(&self, fixed_names: &FixedNames) -> Vec<TextRange> {
        self.calls
            .iter()
            .filter(|path| {
                path.callee == "file.path"
                    && is_base_call(self.context, path)
                    && !is_masked(self.index, path.span)
            })
            .filter_map(|path| {
                let [libraries, package] = &*path.arguments else {
                    return None;
                };
                let search = self.calls.spanning(libraries.span?)?;
                let binding = package.binding.as_ref()?;
                let is_unloaded = self.unloaded.iter().any(|check| {
                    check.holds_in.contains_range(path.span) && check.binding == *binding
                });
                (libraries.name.is_none()
                    && package.name.is_none()
                    && matches!(package.value, Some(StaticArg::Symbol(_)))
                    && search.callee == ".libPaths"
                    && search.arguments.is_empty()
                    && is_base_call(self.context, search)
                    && fixed_names.contains(&binding.name)
                    && is_unloaded)
                    .then_some(search.span)
            })
            .collect()
    }

    fn members_declared_as_functions(
        &self,
        expressions: &[AnyRExpression],
        fixed_names: &FixedNames,
        declarations: &[BindingDeclaration],
    ) -> Vec<TextRange> {
        expressions
            .iter()
            .filter(|expression| {
                let AnyRExpression::RSubset2(subset) = expression else {
                    return false;
                };
                let Some(object) = subset.function().ok().and_then(|object| node_name(&object))
                else {
                    return false;
                };
                let Some(name) = sole_index(subset) else {
                    return false;
                };
                let (scope, _) = self
                    .index
                    .scope_at(expression.syntax().text_trimmed_range().start());
                let (Some(object), Some(name)) = (
                    lexical_binding(self.index, &object, scope),
                    lexical_binding(self.index, &name, scope),
                ) else {
                    return false;
                };
                let is_declared =
                    std::iter::successors(Some(scope), |scope| self.index.scope(*scope).parent())
                        .any(|scope| {
                            declarations.iter().any(|declaration| {
                                declaration.declaring_scope == lexical_scope(scope)
                                    && declaration.binding == name
                                    && declaration.domain
                                        == DeclaredDomain::MemberNames(object.clone())
                            })
                        });
                is_declared
                    && self.is_base_syntax("[[", expression)
                    && fixed_names.contains(&object.name)
                    && fixed_names.contains(&name.name)
            })
            .map(node_range)
            .collect()
    }

    fn base_call(&self, expression: &AnyRExpression, names: &[&str]) -> Option<&'a CallSite> {
        base_call(self.context, self.calls, expression, names)
    }

    fn is_base_syntax(&self, name: &str, near: &AnyRExpression) -> bool {
        let (scope, _) = self
            .index
            .scope_at(near.syntax().text_trimmed_range().start());
        self.context.resolves_to_base(name) && self.index.resolve(name, scope).is_none()
    }
}

fn sole_index(subset: &RSubset2) -> Option<String> {
    let arguments = subset.arguments().ok()?.items();
    let mut items = arguments.iter();
    let index = items.next()?.ok()?;
    if items.next().is_some() || index.name_clause().is_some() {
        return None;
    }
    match index.value()? {
        name @ AnyRExpression::RIdentifier(_) => node_name(&name),
        _ => None,
    }
}

fn base_call<'a>(
    context: &OakParseContext,
    calls: &'a Calls,
    expression: &AnyRExpression,
    names: &[&str],
) -> Option<&'a CallSite> {
    calls
        .spanning(node_range(expression))
        .filter(|call| names.contains(&call.callee.as_str()) && is_base_call(context, call))
}

fn statement_at(parent: &AnyRExpression, span: TextRange) -> Option<AnyRExpression> {
    parent
        .syntax()
        .descendants()
        .filter_map(AnyRExpression::cast)
        .find(|part| node_range(part) == span)
}

fn is_masked(index: &SemanticIndex, span: TextRange) -> bool {
    u32::try_from(span.start).map_or(true, |start| index.is_data_masked(start.into()))
}
