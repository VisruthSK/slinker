use super::text_offset;
use crate::package::Atom;
use crate::syntax::facts::StaticArg;
use crate::syntax::source::TextRange;
use air_r_syntax::{
    AnyRArgumentName, AnyRExpression, AnyRParameterName, AnyRValue, RBinaryExpression, RCall,
    RIdentifier, RIfStatement, RLanguage, RRoot, RStatementList, RSyntaxKind,
};
use biome_rowan::{AstNode, AstNodeList, AstSeparatedList};
use oak_core::syntax_ext::{AnyRStatementExt, RIdentifierExt};
use oak_semantic::semantic_index::{CallKind, DefinitionKind, ScopeId, SemanticIndex, UseId};

#[derive(Debug, Clone)]
pub(super) struct IfRegion {
    pub(super) condition: AnyRExpression,
    pub(super) then_branch: TextRange,
    pub(super) else_branch: Option<TextRange>,
}

pub(super) fn expressions(root: &RRoot) -> Result<Vec<AnyRExpression>, String> {
    let expressions = root
        .syntax()
        .descendants()
        .filter_map(AnyRExpression::cast)
        .collect::<Vec<_>>();
    if root
        .syntax()
        .descendants()
        .filter_map(RIdentifier::cast)
        .any(|name| identifier_name(&name).is_none())
    {
        return Err("escaped identifiers have no established Oak binding identity".into());
    }
    Ok(expressions)
}

pub(super) struct FunctionCall {
    pub(super) scope: ScopeId,
    pub(super) use_id: Option<UseId>,
    pub(super) node: RCall,
}

pub(super) fn function_calls(
    root: &RRoot,
    index: &SemanticIndex,
) -> Result<Vec<FunctionCall>, String> {
    let mut calls = Vec::new();
    for call in index.calls() {
        let AnyRExpression::RCall(node) = call.node.to_node(root.syntax()) else {
            continue;
        };
        if call.kind != CallKind::Function {
            continue;
        }
        let arguments = node.arguments().map_err(|error| error.to_string())?;
        for argument in arguments.items().iter() {
            let argument = argument.map_err(|error| error.to_string())?;
            if let Some(clause) = argument.name_clause() {
                let name = clause.name().map_err(|error| error.to_string())?;
                if argument_name(&name).is_none() {
                    return Err("argument name has no established literal value".into());
                }
            }
        }
        calls.push(FunctionCall {
            scope: call.scope,
            use_id: call.use_id,
            node,
        });
    }
    Ok(calls)
}

pub(super) fn if_regions(root: &RRoot, index: &SemanticIndex) -> Vec<IfRegion> {
    index
        .calls()
        .iter()
        .filter(|call| call.kind == CallKind::Control)
        .filter_map(|call| match call.node.to_node(root.syntax()) {
            AnyRExpression::RIfStatement(statement) => if_region(&statement),
            _ => None,
        })
        .collect()
}

pub(super) fn is_replacement_target(call: &RCall) -> bool {
    call.syntax()
        .parent()
        .and_then(RBinaryExpression::cast)
        .is_some_and(|binary| {
            binary
                .left()
                .is_ok_and(|left| left.syntax() == call.syntax())
                && binary
                    .operator()
                    .is_ok_and(|operator| matches!(operator.text_trimmed(), "<-" | "<<-"))
        })
}

pub(super) struct Assignment {
    pub(super) value: AnyRExpression,
    pub(super) value_first: bool,
}

pub(super) fn assignment_of(root: &RRoot, kind: &DefinitionKind) -> Option<Assignment> {
    let (DefinitionKind::Assignment(pointer) | DefinitionKind::SuperAssignment(pointer)) = kind
    else {
        return None;
    };
    let binary = pointer.to_node(root.syntax());
    let value_first = matches!(
        binary.operator().ok()?.kind(),
        RSyntaxKind::ASSIGN_RIGHT | RSyntaxKind::SUPER_ASSIGN_RIGHT
    );
    let value = if value_first {
        binary.left()
    } else {
        binary.right()
    }
    .ok()?;
    Some(Assignment { value, value_first })
}

pub(super) fn node_range(node: &impl AstNode<Language = RLanguage>) -> TextRange {
    let range = node.syntax().text_trimmed_range();
    TextRange::new(text_offset(range.start()), text_offset(range.end()))
}

pub(super) fn argument_name(name: &AnyRArgumentName) -> Option<String> {
    match name {
        AnyRArgumentName::RIdentifier(identifier) => identifier_name(identifier),
        AnyRArgumentName::RDots(_) => Some("...".to_owned()),
        AnyRArgumentName::RDotDotI(index) => Some(index.syntax().text_trimmed().to_string()),
        AnyRArgumentName::RStringValue(value) => oak_semantic::literal::string_value(value),
        AnyRArgumentName::RNullExpression(_) => Some("NULL".into()),
    }
}

pub(super) fn static_arg_of(expression: &AnyRExpression) -> Option<StaticArg> {
    match expression {
        AnyRExpression::RTrueExpression(_) => Some(StaticArg::Logical(true)),
        AnyRExpression::RFalseExpression(_) => Some(StaticArg::Logical(false)),
        AnyRExpression::AnyRValue(AnyRValue::RStringValue(value)) => {
            oak_semantic::literal::string_value(value)
                .map(|string| StaticArg::String(Atom::from(string)))
        }
        AnyRExpression::RIdentifier(node) => {
            identifier_name(node).map(|name| StaticArg::Symbol(name.into()))
        }
        AnyRExpression::RDots(_) => Some(StaticArg::Symbol("...".into())),
        AnyRExpression::RDotDotI(node) => Some(StaticArg::Symbol(
            node.syntax().text_trimmed().to_string().into(),
        )),
        _ => None,
    }
}

pub(super) fn identifier_name(identifier: &RIdentifier) -> Option<String> {
    let name = identifier.name_text();
    (!name.contains(['\\', '`'])).then_some(name)
}

pub(super) fn node_name(node: &impl AstNode<Language = RLanguage>) -> Option<String> {
    match AnyRExpression::cast(node.syntax().clone())? {
        AnyRExpression::RIdentifier(identifier) => identifier_name(&identifier),
        AnyRExpression::AnyRValue(AnyRValue::RStringValue(value)) => {
            oak_semantic::literal::string_value(&value)
        }
        _ => None,
    }
}

pub(super) fn parameter_name(name: &AnyRParameterName) -> Option<String> {
    match name {
        AnyRParameterName::RIdentifier(identifier) => identifier_name(identifier),
        AnyRParameterName::RDots(_) => Some("...".to_owned()),
        AnyRParameterName::RDotDotI(node) => Some(node.syntax().text_trimmed().to_string()),
        AnyRParameterName::RBogusParameterName(_) => None,
    }
}

pub(super) fn statement_expressions(
    statements: &RStatementList,
) -> impl Iterator<Item = AnyRExpression> {
    statements
        .iter()
        .filter_map(|statement| statement.expression())
}

fn if_region(statement: &RIfStatement) -> Option<IfRegion> {
    let then_branch = node_range(&statement.consequence().ok()?);
    let else_branch = statement
        .else_clause()
        .and_then(|clause| clause.alternative().ok())
        .map(|alternative| node_range(&alternative));
    Some(IfRegion {
        condition: statement.condition().ok()?,
        then_branch,
        else_branch,
    })
}

#[cfg(test)]
#[path = "../../../tests/unit/syntax/oak/census.rs"]
mod tests;
