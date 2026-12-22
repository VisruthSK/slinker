use super::census::{IfRegion, node_range};
use super::context::OakParseContext;
use super::proofs::is_base_call;
use super::{CallSite, static_first_string};
use crate::syntax::facts::{NameRef, PackageGuard, PackageRef, StaticArg, SyntaxEffect};
use crate::syntax::source::TextRange;
use air_r_syntax::AnyRExpression;
use biome_rowan::AstNode;
use oak_semantic::semantic_index::SemanticIndex;

pub(super) fn apply_guard_regions_to_references(
    regions: &[(TextRange, PackageGuard)],
    references: &mut [NameRef],
) {
    for (range, guard) in regions {
        for reference in references.iter_mut() {
            if range.contains_range(reference.span.range()) {
                push_guard(&mut reference.guards, guard.clone());
            }
        }
    }
}

pub(super) fn apply_guard_regions_to_package_refs(
    regions: &[(TextRange, PackageGuard)],
    references: &mut [PackageRef],
) {
    for (range, guard) in regions {
        for reference in references.iter_mut() {
            if range.contains_range(reference.span.range()) {
                push_guard(&mut reference.guards, guard.clone());
            }
        }
    }
}

pub(super) fn apply_guard_regions_to_calls(
    regions: &[(TextRange, PackageGuard)],
    calls: &mut [CallSite],
) {
    for (range, guard) in regions {
        for call in calls.iter_mut() {
            if range.contains_range(call.span.range()) {
                push_guard(&mut call.guards, guard.clone());
            }
        }
    }
}

pub(super) fn apply_guard_regions_to_effects(
    regions: &[(TextRange, PackageGuard)],
    effects: &mut [SyntaxEffect],
) {
    for (range, guard) in regions {
        for effect in effects.iter_mut() {
            if range.contains_range(effect.span.range()) {
                push_guard(&mut effect.guards, guard.clone());
            }
        }
    }
}

pub(super) fn if_guard_regions(
    context: &OakParseContext,
    index: &SemanticIndex,
    regions: &[IfRegion],
    calls: &[CallSite],
) -> Vec<(TextRange, PackageGuard)> {
    let mut guards = Vec::new();
    for region in regions {
        let (scope, _) = index.scope_at(region.condition.syntax().text_trimmed_range().start());
        if !context.resolves_to_base("if") || index.resolve("if", scope).is_some() {
            continue;
        }
        let mut required = Vec::new();
        required_calls(&region.condition, context, index, &mut required);
        for range in required {
            let Some(call) = calls
                .iter()
                .find(|call| call.span.range() == range && is_base_call(context, call))
            else {
                continue;
            };
            let guard =
                match call.callee.as_str() {
                    "requireNamespace" => static_first_string(call)
                        .map(|package| PackageGuard::Available(package.into())),
                    "isNamespaceLoaded" => static_first_string(call)
                        .map(|package| PackageGuard::Loaded(package.into())),
                    _ => None,
                };
            if let Some(guard) = guard {
                guards.push((region.then_branch, guard));
            }
        }
    }
    guards
}

pub(super) fn hook_guard_regions(
    context: &OakParseContext,
    calls: &[CallSite],
) -> Vec<(TextRange, PackageGuard)> {
    let mut guards = Vec::new();
    for call in calls {
        if call.callee != "setHook" || !is_base_call(context, call) {
            continue;
        }
        let Some(event_argument) = call.arguments.first() else {
            continue;
        };
        let Some(callback_argument) = call.arguments.get(1) else {
            continue;
        };
        let Some(event_call) = calls.iter().find(|nested| {
            nested.callee == "packageEvent"
                && is_base_call(context, nested)
                && event_argument
                    .span
                    .as_ref()
                    .is_some_and(|span| span.range().contains_range(nested.span.range()))
        }) else {
            continue;
        };
        let Some(package) = static_first_string(event_call) else {
            continue;
        };
        let event = event_call
            .static_arg(1)
            .and_then(|argument| match argument {
                StaticArg::String(value) => Some(value.as_str()),
                StaticArg::Symbol(_) | StaticArg::Logical(_) => None,
            });
        if event == Some("onLoad")
            && let Some(span) = &callback_argument.span
        {
            guards.push((span.range(), PackageGuard::Selected(package.into())));
        }
    }
    guards
}

fn required_calls(
    condition: &AnyRExpression,
    context: &OakParseContext,
    index: &SemanticIndex,
    required: &mut Vec<TextRange>,
) {
    match condition {
        AnyRExpression::RCall(call) => required.push(node_range(call)),
        AnyRExpression::RParenthesizedExpression(parentheses) => {
            if let Ok(body) = parentheses.body() {
                required_calls(&body, context, index, required);
            }
        }
        AnyRExpression::RBinaryExpression(binary) => {
            let Ok(operator) = binary.operator() else {
                return;
            };
            let name = operator.text_trimmed();
            let (scope, _) = index.scope_at(binary.range().start());
            if name == "&&"
                && context.resolves_to_base(name)
                && index.resolve(name, scope).is_none()
                && let (Ok(left), Ok(right)) = (binary.left(), binary.right())
            {
                required_calls(&left, context, index, required);
                required_calls(&right, context, index, required);
            }
        }
        _ => {}
    }
}

pub(super) fn push_guard(guards: &mut Vec<PackageGuard>, guard: PackageGuard) {
    if !guards.contains(&guard) {
        guards.push(guard);
    }
}
