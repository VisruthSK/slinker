use super::census::{argument_name, node_name, statement_expressions};
use super::context::OakParseContext;
use super::proofs::is_base_call;
use super::{node_range, outer_function};
use crate::base_classes::{ConsumedValue, OPTION_CONSUMERS};
use crate::package::Atom;
use crate::syntax::facts::{Calls, OptionRead, OptionSetting, OptionUses, StaticArg};
use air_r_syntax::{
    AnyRExpression, RArgument, RBinaryExpression, RCall, RIfStatement, RParameter, RRoot,
};
use biome_rowan::{AstNode, AstSeparatedList};
use oak_semantic::semantic_index::SemanticIndex;
use std::collections::BTreeSet;

pub(super) fn collect_option_settings(
    root: &RRoot,
    context: &OakParseContext,
    calls: &Calls,
) -> Vec<OptionSetting> {
    let mut settings = Vec::new();
    let body = statement_expressions(&root.statements())
        .find_map(|expression| outer_function(&expression))
        .and_then(|function| function.body().ok());
    if let Some(body) = body {
        visit(&body, context, calls, &mut settings);
    }
    settings
}

fn visit(
    statement: &AnyRExpression,
    context: &OakParseContext,
    calls: &Calls,
    settings: &mut Vec<OptionSetting>,
) {
    match statement {
        AnyRExpression::RBracedStatements(block) => {
            for statement in statement_expressions(&block.statements()) {
                visit(&statement, context, calls, settings);
            }
        }
        AnyRExpression::RIfStatement(branch) => {
            if let Some(setting) = guarded_setting(branch, context, calls) {
                settings.push(setting);
                return;
            }
            let alternative = branch
                .else_clause()
                .and_then(|clause| clause.alternative().ok());
            for branch in branch.consequence().ok().into_iter().chain(alternative) {
                visit(&branch, context, calls, settings);
            }
        }
        AnyRExpression::RCall(call) => settings.extend(setting(call, context, calls)),
        _ => {}
    }
}

fn guarded_setting(
    branch: &RIfStatement,
    context: &OakParseContext,
    calls: &Calls,
) -> Option<OptionSetting> {
    if branch.else_clause().is_some() {
        return None;
    }
    let consequence = branch.consequence().ok()?;
    let only = match &consequence {
        AnyRExpression::RBracedStatements(block) => {
            let block = block.statements();
            let mut statements = statement_expressions(&block);
            let first = statements.next()?;
            statements.next().is_none().then_some(first)?
        }
        _ => consequence,
    };
    let AnyRExpression::RCall(call) = only else {
        return None;
    };
    let inner = setting(&call, context, calls)?;
    let AnyRExpression::RCall(condition) = branch.condition().ok()? else {
        return None;
    };
    let is_null = calls.spanning(node_range(&AnyRExpression::RCall(condition)))?;
    let [checked] = &*is_null.arguments else {
        return None;
    };
    let read = calls.spanning(checked.span?)?;
    let [option] = &*read.arguments else {
        return None;
    };
    let guards_the_setting = is_null.callee == "is.null"
        && is_base_call(context, is_null)
        && read.callee == "getOption"
        && is_base_call(context, read)
        && matches!(&option.value, Some(StaticArg::String(name)) if *name == inner.name.as_str());
    guards_the_setting.then(|| OptionSetting {
        statement: node_range(&AnyRExpression::RIfStatement(branch.clone())),
        ..inner
    })
}

fn setting(call: &RCall, context: &OakParseContext, calls: &Calls) -> Option<OptionSetting> {
    let statement = node_range(&AnyRExpression::RCall(call.clone()));
    let site = calls.spanning(statement)?;
    if site.callee != "options" || !is_base_call(context, site) {
        return None;
    }
    let arguments = call.arguments().ok()?.items();
    let mut arguments = arguments.iter().filter_map(std::result::Result::ok);
    let only = arguments.next()?;
    if arguments.next().is_some() || !evaluates_without_effect(&only) {
        return None;
    }
    let name = only.name_clause()?.name().ok()?;
    Some(OptionSetting {
        name: Atom::from(argument_name(&name)?.as_str()),
        callee: node_range(&call.function().ok()?),
        statement,
    })
}

fn evaluates_without_effect(argument: &RArgument) -> bool {
    match argument.value() {
        Some(
            AnyRExpression::RIdentifier(_)
            | AnyRExpression::RFunctionDefinition(_)
            | AnyRExpression::AnyRValue(_)
            | AnyRExpression::RTrueExpression(_)
            | AnyRExpression::RFalseExpression(_),
        ) => true,
        Some(AnyRExpression::RNamespaceExpression(access)) => access
            .left()
            .ok()
            .is_some_and(|package| node_name(&package).is_some()),
        _ => false,
    }
}

pub(super) fn collect_option_reads(
    expressions: &[AnyRExpression],
    context: &OakParseContext,
    index: &SemanticIndex,
    calls: &Calls,
) -> Vec<OptionRead> {
    let mut reads = expressions
        .iter()
        .filter_map(|expression| {
            let AnyRExpression::RCall(_) = expression else {
                return None;
            };
            let span = node_range(expression);
            let read = calls.spanning(span)?;
            if read.callee != "getOption" || !is_base_call(context, read) {
                return None;
            }
            let mut flow = OptionFlow {
                expressions,
                context,
                index,
                calls,
                generics: BTreeSet::new(),
                variables: BTreeSet::new(),
            };
            let uses = match flow.follow(expression) {
                Some(()) => OptionUses::Known {
                    generics: flow.generics,
                    held_in_variable: !flow.variables.is_empty(),
                },
                None => OptionUses::Unknown,
            };
            Some(OptionRead { span, uses })
        })
        .collect::<Vec<_>>();
    reads.sort_by_key(|read| (read.span.start, read.span.end));
    reads.dedup_by_key(|read| read.span);
    reads
}

struct OptionFlow<'a> {
    expressions: &'a [AnyRExpression],
    context: &'a OakParseContext,
    index: &'a SemanticIndex,
    calls: &'a Calls,
    generics: BTreeSet<Atom>,
    variables: BTreeSet<String>,
}

impl OptionFlow<'_> {
    fn follow(&mut self, value: &AnyRExpression) -> Option<()> {
        for ancestor in value.syntax().ancestors().skip(1) {
            if let Some(parameter) = RParameter::cast_ref(&ancestor) {
                return self.follow_variable(&node_name(&parameter.name().ok()?)?);
            }
            if let Some(consumer) = AnyRExpression::cast(ancestor) {
                return self.follow_into(value, &consumer);
            }
        }
        None
    }

    fn follow_into(&mut self, value: &AnyRExpression, consumer: &AnyRExpression) -> Option<()> {
        match consumer {
            AnyRExpression::RParenthesizedExpression(_) => self.follow(consumer),
            AnyRExpression::RBracedStatements(block) => {
                let last = statement_expressions(&block.statements()).last()?;
                if last.syntax() == value.syntax() {
                    self.follow(consumer)
                } else {
                    Some(())
                }
            }
            AnyRExpression::RIfStatement(branch) => {
                if branch.condition().ok()?.syntax() == value.syntax() {
                    Some(())
                } else {
                    self.follow(consumer)
                }
            }
            AnyRExpression::RBinaryExpression(assignment) if is_local_assignment(assignment) => {
                if assignment.right().ok()?.syntax() != value.syntax() {
                    return None;
                }
                let AnyRExpression::RIdentifier(target) = assignment.left().ok()? else {
                    return None;
                };
                self.follow_variable(&node_name(&target)?)?;
                self.follow(consumer)
            }
            AnyRExpression::RBinaryExpression(_) | AnyRExpression::RUnaryExpression(_) => {
                self.consume(consumer)
            }
            AnyRExpression::RCall(call) => {
                if call.function().ok()?.syntax() == value.syntax() {
                    return None;
                }
                self.consume(consumer)
            }
            _ => None,
        }
    }

    fn consume(&mut self, call: &AnyRExpression) -> Option<()> {
        let site = self.calls.spanning(node_range(call))?;
        if !is_base_call(self.context, site) {
            return None;
        }
        let consumer = OPTION_CONSUMERS
            .iter()
            .find(|consumer| site.callee == consumer.name)?;
        self.generics
            .extend(consumer.generics.iter().map(|generic| Atom::from(*generic)));
        match consumer.result {
            ConsumedValue::Dropped => Some(()),
            ConsumedValue::Kept => self.follow(call),
        }
    }

    fn follow_variable(&mut self, name: &str) -> Option<()> {
        if !self.variables.insert(name.to_owned()) {
            return Some(());
        }
        let reads = self
            .index
            .uses_of(name)
            .into_iter()
            .map(|(_, _, read)| usize::from(read.range().start()))
            .collect::<Vec<_>>();
        for start in reads {
            let read = self
                .expressions
                .iter()
                .find(|expression| {
                    matches!(expression, AnyRExpression::RIdentifier(_))
                        && node_range(*expression).start == start
                })?
                .clone();
            self.follow(&read)?;
        }
        Some(())
    }
}

fn is_local_assignment(expression: &RBinaryExpression) -> bool {
    expression
        .operator()
        .is_ok_and(|operator| matches!(operator.text_trimmed(), "<-" | "="))
}
