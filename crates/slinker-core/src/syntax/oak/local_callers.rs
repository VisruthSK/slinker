use super::census::{argument_name, node_name, parameter_name};
use super::declarations::callable_name;
use crate::syntax::facts::{CallableName, FunctionOrigin};
use air_r_syntax::{AnyRExpression, RCall, RFunctionDefinition, RSyntaxNode};
use biome_rowan::{AstNode, AstSeparatedList, TextRange};
use oak_semantic::arguments::{MatchScope, match_arguments};
use oak_semantic::semantic_index::{DefinitionKind, ScopeId, ScopeKind, SemanticIndex};
use oak_semantic::value_origins::assigned_value;
use std::collections::HashSet;

const READS_OWN_CALL: &[&str] = &[
    "Recall",
    "match.call",
    "sys.call",
    "sys.calls",
    "sys.function",
];

pub(super) fn functions_passed_to_parameter(
    index: &SemanticIndex,
    value: &AnyRExpression,
) -> Option<Box<[FunctionOrigin]>> {
    let root = value.syntax().ancestors().last()?;
    let mut callers = LocalCallers {
        index,
        root,
        seen: HashSet::new(),
        functions: Vec::new(),
    };
    callers.follow_parameter(value)?;
    (!callers.functions.is_empty()).then(|| callers.functions.into())
}

struct LocalCallers<'a> {
    index: &'a SemanticIndex,
    root: RSyntaxNode,
    seen: HashSet<(ScopeId, String)>,
    functions: Vec<FunctionOrigin>,
}

impl LocalCallers<'_> {
    fn follow(&mut self, value: &AnyRExpression) -> Option<()> {
        let function = match value {
            AnyRExpression::RFunctionDefinition(_) => FunctionOrigin::Literal,
            AnyRExpression::RNamespaceExpression(_) => FunctionOrigin::Named(callable_name(value)?),
            AnyRExpression::RIdentifier(_) => {
                let (_, scope, name) = self.read(value)?;
                if self.is_defined_around(scope, &name) {
                    return self.follow_parameter(value);
                }
                FunctionOrigin::Named(CallableName {
                    package: None,
                    name: name.as_str().into(),
                })
            }
            _ => return None,
        };
        if !self.functions.contains(&function) {
            self.functions.push(function);
        }
        Some(())
    }

    fn follow_parameter(&mut self, value: &AnyRExpression) -> Option<()> {
        let (range, scope, name) = self.read(value)?;
        let (_, use_id, _) = self
            .index
            .uses_of(&name)
            .into_iter()
            .find(|(_, _, read)| read.range() == range)?;
        if !self.index.use_is_bound(scope, use_id) {
            return None;
        }
        let mut definitions = self.index.reaching_definitions(scope, use_id).into_iter();
        let (owner, definition) = definitions.next()?;
        if definitions.next().is_some()
            || !matches!(
                self.index.definitions(owner)[definition].kind(),
                DefinitionKind::Parameter(_)
            )
            || self.definitions_named(owner, &name) != 1
        {
            return None;
        }
        let parent = self.index.scope(owner).parent()?;
        if self.index.scope(parent).kind() != ScopeKind::Function {
            return None;
        }
        if !self.seen.insert((owner, name.clone())) {
            return Some(());
        }
        let function = self.function_of(owner)?;
        let formals = formals(&function)?;
        let formal = formals.iter().position(|formal| *formal == name)?;
        for call in self.every_call(parent, &function)? {
            let arguments = call
                .arguments()
                .ok()?
                .items()
                .iter()
                .collect::<Result<Vec<_>, _>>()
                .ok()?;
            let names = arguments
                .iter()
                .map(|argument| match argument.name_clause() {
                    Some(clause) => argument_name(&clause.name().ok()?).map(Some),
                    None => Some(None),
                })
                .collect::<Option<Vec<_>>>()?;
            let values = arguments
                .iter()
                .map(|argument| argument.value())
                .collect::<Option<Vec<_>>>()?;
            if values
                .iter()
                .any(|value| matches!(value, AnyRExpression::RDots(_)))
            {
                return None;
            }
            let matched = match_arguments(
                names.iter().map(|name| name.as_deref()),
                &formals,
                MatchScope::Signature,
            )
            .ok()?;
            self.follow(&values[matched.argument(formal)?])?;
        }
        Some(())
    }

    fn read(&self, value: &AnyRExpression) -> Option<(TextRange, ScopeId, String)> {
        let name = node_name(value)?;
        let range = value.syntax().text_trimmed_range();
        let (scope, ..) = self
            .index
            .uses_of(&name)
            .into_iter()
            .find(|(_, _, read)| read.range() == range)?;
        Some((range, scope, name))
    }

    fn definitions_named(&self, scope: ScopeId, name: &str) -> usize {
        let symbols = self.index.symbols(scope);
        self.index
            .definitions(scope)
            .iter()
            .filter(|(_, definition)| symbols.symbol(definition.symbol()).name() == name)
            .count()
    }

    fn is_defined_around(&self, scope: ScopeId, name: &str) -> bool {
        self.index
            .ancestor_scope_ids(scope)
            .any(|scope| self.definitions_named(scope, name) != 0)
    }

    fn function_of(&self, scope: ScopeId) -> Option<RFunctionDefinition> {
        let range = self.index.scope(scope).range();
        self.root
            .descendants()
            .filter_map(RFunctionDefinition::cast)
            .find(|function| function.syntax().text_trimmed_range() == range)
    }

    fn every_call(&self, parent: ScopeId, function: &RFunctionDefinition) -> Option<Vec<RCall>> {
        let symbols = self.index.symbols(parent);
        let name = self
            .index
            .definitions(parent)
            .iter()
            .find_map(|(_, definition)| {
                let DefinitionKind::Assignment(assignment) = definition.kind() else {
                    return None;
                };
                let value = assigned_value(&assignment.to_node(&self.root))?;
                (value.syntax() == function.syntax())
                    .then(|| symbols.symbol(definition.symbol()).name())
            })?;
        let reads_own_call = function
            .syntax()
            .descendants()
            .filter_map(AnyRExpression::cast)
            .filter_map(|expression| node_name(&expression))
            .any(|read| READS_OWN_CALL.contains(&read.as_str()));
        let named_elsewhere = self
            .root
            .descendants()
            .filter_map(AnyRExpression::cast)
            .any(|expression| match &expression {
                AnyRExpression::AnyRValue(_) => {
                    node_name(&expression).is_some_and(|text| text.contains(name))
                }
                AnyRExpression::RExtractExpression(extract) => extract
                    .right()
                    .is_ok_and(|member| node_name(&member).as_deref() == Some(name)),
                _ => false,
            });
        if self.definitions_named(parent, name) != 1
            || reads_own_call
            || named_elsewhere
            || self
                .index
                .quoted_names()
                .iter()
                .any(|quoted| quoted.name == name)
        {
            return None;
        }
        self.index
            .uses_of(name)
            .into_iter()
            .map(|(_, _, read)| {
                self.root
                    .descendants()
                    .filter_map(RCall::cast)
                    .find(|call| {
                        call.function().is_ok_and(|callee| {
                            callee.syntax().text_trimmed_range() == read.range()
                        })
                    })
            })
            .collect()
    }
}

fn formals(function: &RFunctionDefinition) -> Option<Vec<String>> {
    function
        .parameters()
        .ok()?
        .items()
        .iter()
        .map(|parameter| parameter_name(&parameter.ok()?.name().ok()?))
        .collect()
}
