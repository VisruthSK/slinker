use super::census::{FunctionRegion, assignment_of, node_range};
use super::context::OakParseContext;
use super::{LiveUse, innermost_function_region};
use crate::syntax::facts::{CallSite, CalleeKind};
use crate::syntax::source::TextRange;
use air_r_syntax::{
    AnyRExpression, RArgument, RFunctionDefinition, RParameterDefault, RRoot, RSyntaxNode,
};
use biome_rowan::AstNode;
use oak_semantic::semantic_index::{
    DefinitionKind, ScopeId, ScopeKind, SemanticDiagnostic, SemanticIndex, UseId,
};

pub(super) fn for_binding_is_unproved(
    root: &RRoot,
    index: &SemanticIndex,
    context: &OakParseContext,
    scope: ScopeId,
    use_id: UseId,
) -> bool {
    let range = index.uses(scope)[use_id].range();
    index
        .reaching_definitions(scope, use_id)
        .any(|(owner, id)| {
            let DefinitionKind::ForVariable(pointer) = index.definitions(owner)[id].kind() else {
                return false;
            };
            let statement = pointer.to_node(root.syntax());
            let sequence_use = statement.sequence().ok().is_some_and(|sequence| {
                sequence.syntax().text_trimmed_range().contains_range(range)
            });
            sequence_use || may_be_skipped_before(statement.syntax(), range, index, context)
        })
}

pub(super) fn assignment_may_be_skipped(
    root: &RRoot,
    index: &SemanticIndex,
    context: &OakParseContext,
    scope: ScopeId,
    use_id: UseId,
) -> bool {
    let range = index.uses(scope)[use_id].range();
    index
        .reaching_definitions(scope, use_id)
        .any(|(owner, id)| match index.definitions(owner)[id].kind() {
            DefinitionKind::Assignment(pointer) => may_be_skipped_before(
                pointer.to_node(root.syntax()).syntax(),
                range,
                index,
                context,
            ),
            DefinitionKind::Assign { node, .. } => {
                may_be_skipped_before(node.to_node(root.syntax()).syntax(), range, index, context)
            }
            DefinitionKind::SuperAssignment(_)
            | DefinitionKind::Parameter(_)
            | DefinitionKind::ForVariable(_)
            | DefinitionKind::Import { .. } => false,
        })
}

pub(super) fn superassignment_target_is_established(
    root: &RRoot,
    index: &SemanticIndex,
    context: &OakParseContext,
    site: ScopeId,
    name: &str,
    range: biome_rowan::TextRange,
) -> bool {
    let ambiguous = index.diagnostics().iter().any(|diagnostic| {
        matches!(diagnostic, SemanticDiagnostic::AmbiguousSuperAssignment { range: at, .. } if *at == range)
    });
    let owner = index.ancestor_scope_ids(site).skip(1).find(|scope| {
        index.scope(*scope).kind() == ScopeKind::Function
            && index.definitions(*scope).iter().any(|(_, definition)| {
                definition.range() == range
                    && matches!(definition.kind(), DefinitionKind::SuperAssignment(_))
            })
    });
    let Some(owner) = owner.filter(|_| !ambiguous) else {
        return false;
    };
    let read_is_bound = index.uses(site).iter().any(|(use_id, use_site)| {
        index.symbols(site).symbol(use_site.symbol()).name() == name
            && index
                .enclosing_bindings(site, use_id)
                .is_some_and(|(scope, bindings)| scope == owner && !bindings.may_be_unbound())
            && !assignment_may_be_skipped(root, index, context, site, use_id)
    });
    read_is_bound
        || index.definitions(owner).iter().any(|(_, definition)| {
            index.symbols(owner).symbol(definition.symbol()).name() == name
                && match definition.kind() {
                    DefinitionKind::Parameter(_) => true,
                    DefinitionKind::Assignment(pointer) => {
                        let assignment = pointer.to_node(root.syntax());
                        definition.range().end() <= range.start()
                            && !may_be_skipped_before(assignment.syntax(), range, index, context)
                            && !is_conditional_before(assignment.syntax(), range)
                    }
                    _ => false,
                }
        })
}

fn is_conditional_before(definition: &RSyntaxNode, position: biome_rowan::TextRange) -> bool {
    definition
        .ancestors()
        .skip(1)
        .take_while(|node| !node.text_trimmed_range().contains_range(position))
        .any(|node| {
            matches!(
                AnyRExpression::cast(node),
                Some(
                    AnyRExpression::RIfStatement(_)
                        | AnyRExpression::RForStatement(_)
                        | AnyRExpression::RWhileStatement(_)
                )
            )
        })
}

fn may_be_skipped_before(
    definition: &RSyntaxNode,
    use_range: biome_rowan::TextRange,
    index: &SemanticIndex,
    context: &OakParseContext,
) -> bool {
    definition
        .ancestors()
        .skip(1)
        .take_while(|node| !RFunctionDefinition::can_cast(node.kind()))
        .take_while(|node| !node.text_trimmed_range().contains_range(use_range))
        .any(|node| {
            let stable = |operation: &str| {
                let (scope, _) = index.scope_at(node.text_trimmed_range().start());
                context.resolves_to_base(operation) && index.resolve(operation, scope).is_none()
            };
            match AnyRExpression::cast(node.clone()) {
                Some(
                    AnyRExpression::RBracedStatements(_)
                    | AnyRExpression::RIfStatement(_)
                    | AnyRExpression::RForStatement(_)
                    | AnyRExpression::RWhileStatement(_),
                ) => false,
                Some(AnyRExpression::RParenthesizedExpression(_)) => !stable("("),
                Some(AnyRExpression::RBinaryExpression(binary)) => {
                    !binary.operator().ok().is_some_and(|operator| {
                        matches!(operator.text_trimmed(), "<-" | "=" | "->" | "<<-" | "->>")
                            && stable(operator.text_trimmed())
                    })
                }
                Some(_) => true,
                None => {
                    RArgument::can_cast(node.kind()) || RParameterDefault::can_cast(node.kind())
                }
            }
        })
}

pub(super) fn formal_default_use_is_bound(regions: &[FunctionRegion], live_use: &LiveUse) -> bool {
    let mut containing = regions
        .iter()
        .filter(|region| {
            region
                .formals
                .contains_range(TextRange::new(live_use.start, live_use.end))
        })
        .collect::<Vec<_>>();
    containing.sort_by_key(|region| region.formals.end.saturating_sub(region.formals.start));
    containing
        .into_iter()
        .any(|region| region.parameters.contains(&live_use.name))
}

pub(super) fn recursive_closure_binding_is_initialized(
    root: &RRoot,
    index: &SemanticIndex,
    functions: &[FunctionRegion],
    live_use: &LiveUse,
) -> bool {
    let Some(function) = innermost_function_region(functions, live_use.start) else {
        return false;
    };
    index
        .reaching_definitions(live_use.scope, live_use.use_id)
        .filter(|(scope, _)| *scope != live_use.scope)
        .any(|(scope, definition_id)| {
            let definition = &index.definitions(scope)[definition_id];
            if !matches!(definition.kind(), DefinitionKind::Assignment(_)) {
                return false;
            }
            let symbol = index.symbols(scope).symbol(definition.symbol());
            if symbol.name() != live_use.name {
                return false;
            }
            assignment_of(root, definition.kind()).is_some_and(|assignment| {
                matches!(&assignment.value, AnyRExpression::RFunctionDefinition(value)
                    if node_range(value).start == function.function_start)
            })
        })
}

pub(super) fn is_base_call(context: &OakParseContext, call: &CallSite) -> bool {
    if call.callee_kind != CalleeKind::DefinitelyExternal {
        return false;
    }
    match call.qualified_package() {
        Some("base") => true,
        Some(_) => false,
        None => context.resolves_to_base(&call.callee),
    }
}
