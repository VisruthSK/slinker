use super::text_offset;
use crate::package::Atom;
use crate::syntax::facts::StaticArg;
use crate::syntax::source::TextRange;
use air_r_syntax::{
    AnyRArgumentName, AnyRExpression, AnyRParameterName, AnyRValue, RCall, RIdentifier,
    RIfStatement, RLanguage, RRoot, RStatementList,
};
use biome_rowan::{AstNode, AstNodeList, AstPtr, AstSeparatedList};
use oak_core::syntax_ext::AnyRStatementExt;
use oak_semantic::names::RIdentifierExt;
use oak_semantic::semantic_index::{Call, CallKind, ScopeId, SemanticIndex, UseId};
use rustc_hash::FxHashMap;

#[derive(Debug, Clone)]
pub(super) struct IfRegion {
    pub(super) condition: AnyRExpression,
    pub(super) then_branch: TextRange,
    pub(super) else_branch: Option<TextRange>,
}

pub(super) fn expressions(root: &RRoot) -> Result<Vec<AnyRExpression>, String> {
    root.syntax()
        .descendants()
        .filter_map(AnyRExpression::cast)
        .map(|expression| {
            let is_readable = match &expression {
                AnyRExpression::RIdentifier(name) => is_readable_name(name),
                AnyRExpression::RNamespaceExpression(access) => [access.left(), access.right()]
                    .into_iter()
                    .all(|name| name.is_ok_and(|name| node_name(&name).is_some())),
                _ => true,
            };
            is_readable
                .then_some(expression)
                .ok_or_else(|| "identifier has no established literal name".into())
        })
        .collect()
}

pub(super) struct IndexedNodes<'a>(FxHashMap<AstPtr<AnyRExpression>, &'a AnyRExpression>);

impl<'a> IndexedNodes<'a> {
    pub(super) fn new(expressions: &'a [AnyRExpression]) -> Self {
        let mut nodes = FxHashMap::default();
        for expression in expressions {
            if matches!(
                expression,
                AnyRExpression::RIdentifier(_) | AnyRExpression::AnyRValue(_)
            ) {
                continue;
            }
            nodes.entry(AstPtr::new(expression)).or_insert(expression);
        }
        Self(nodes)
    }

    pub(super) fn of(&self, call: &Call) -> &'a AnyRExpression {
        self.0[&call.node]
    }
}

pub(super) struct FunctionCall {
    pub(super) scope: ScopeId,
    pub(super) use_id: Option<UseId>,
    pub(super) node: RCall,
}

pub(super) fn function_calls(
    nodes: &IndexedNodes<'_>,
    index: &SemanticIndex,
) -> Result<Vec<FunctionCall>, String> {
    let mut calls = Vec::new();
    for call in index.calls() {
        let AnyRExpression::RCall(node) = nodes.of(call) else {
            continue;
        };
        let arguments = node.arguments().map_err(|error| error.to_string())?;
        for argument in arguments.items().iter() {
            let argument = argument.map_err(|error| error.to_string())?;
            if let Some(clause) = argument.name_clause() {
                let name = clause.name().map_err(|error| error.to_string())?;
                let is_readable = match &name {
                    AnyRArgumentName::RIdentifier(identifier) => is_readable_name(identifier),
                    name => argument_name(name).is_some(),
                };
                if !is_readable {
                    return Err("argument name has no established literal value".into());
                }
            }
        }
        if call.kind == CallKind::Function {
            calls.push(FunctionCall {
                scope: call.scope,
                use_id: call.use_id,
                node: node.clone(),
            });
        }
    }
    Ok(calls)
}

pub(super) fn if_regions(nodes: &IndexedNodes<'_>, index: &SemanticIndex) -> Vec<IfRegion> {
    index
        .calls()
        .iter()
        .filter_map(|call| match nodes.of(call) {
            AnyRExpression::RIfStatement(statement) => if_region(statement),
            _ => None,
        })
        .collect()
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

fn is_readable_name(identifier: &RIdentifier) -> bool {
    identifier
        .name_token()
        .is_ok_and(|token| !token.text_trimmed().starts_with('`'))
        || identifier_name(identifier).is_some()
}

pub(super) fn identifier_name(identifier: &RIdentifier) -> Option<String> {
    identifier.symbol_name()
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
