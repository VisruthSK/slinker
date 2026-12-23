use super::census::{argument_name, node_name, statement_expressions};
use super::context::OakParseContext;
use super::proofs::is_base_call;
use super::{node_range, outer_function};
use crate::package::Atom;
use crate::syntax::facts::{Calls, OptionSetting, StaticArg};
use air_r_syntax::{AnyRExpression, RArgument, RCall, RIfStatement, RRoot};
use biome_rowan::AstSeparatedList;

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
