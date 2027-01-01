use crate::package::{Atom, BindingName, PackageName};
use crate::profile::{self, Probe};
use crate::syntax::facts::{
    CallArgument, CallSite, CallableName, CalledFunction, CalleeKind, Calls, EvalPhase, FixedNames,
    FunctionFrame, FunctionOrigin, LexicalBindingId, LexicalScopeId, NameRef, NameRefKind,
    PackageRef, ParsedExpression, ParsedRFile, PinnedDefault, QuotedName, ReplacementValue,
    ResourceArguments, ResourcePackage, ResourceRef, SemanticIssue, SemanticIssueKind, StaticArg,
    SyntaxEffect, SyntaxEffectKind, UnchangedParameter,
};
use crate::syntax::source::{SourceId, TextRange};
use air_r_parser::{RParserOptions, parse};
use air_r_syntax::{AnyRExpression, AnyRValue, RCall, RExtractExpression, RRoot};
use biome_rowan::{AstNode, AstSeparatedList};
use local_callers::resolve_functions_passed_to_parameters;
use oak_semantic::build_index;
use oak_semantic::semantic_index::{
    CallKind, DefinitionKind, ScopeId, ScopeKind, SemanticDiagnostic, SemanticIndex, SymbolFlags,
    UseId,
};
use oak_semantic::value_origins::{Origins, ValueOrigins, assigned_value};
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::BTreeSet;

mod census;
use census::{
    FunctionCall, IfRegion, IndexedNodes, expressions, function_calls, if_regions, node_name,
    node_range, parameter_name, statement_expressions, static_arg_of,
};
mod context;
mod contradictions;
mod declarations;
mod enclosures;
mod environments;
mod function_checks;
mod glue_text;
mod guards;
mod local_callers;
mod namespace;
mod options;
mod overwrites;
mod proofs;
mod quoted_calls;
mod removal;
#[cfg(test)]
#[path = "../../../tests/unit/syntax/oak/parser.rs"]
mod tests;

pub(crate) use context::Lookups;
pub use context::OakParseContext;
pub(crate) use context::SharedNames;
pub(crate) use context::{NamespaceImportResolution, NamespaceImports};

use context::SlinkerImportsResolver;
use contradictions::contradicted_declarations;
use declarations::{
    Declarations, callable_name, collect_declarations, error_message_code, sole_positional_argument,
};
use enclosures::{FunctionSources, modified_name, replacement_target, returned_calls};
use environments::Environments;
use function_checks::mark_checked_functions;
pub(crate) use glue_text::names_in_glue_text;
use glue_text::texts_with_braces;
use guards::{apply_guard_regions, hook_guard_regions, if_guard_regions};
use namespace::{
    collect_active_bindings, collect_member_calls, collect_namespace_info_reads,
    collect_namespace_uses, namespace_access_facts, shadowed_namespace_operators,
};
use options::{collect_option_reads, collect_option_settings};
use overwrites::LocalValues;
use proofs::is_base_call;
use quoted_calls::quoted_local_calls;
use removal::{Removals, rebound_dispatch_state};

#[derive(Debug, Default, Clone, Copy)]
pub struct OakParser;

#[derive(Debug, Clone)]
struct LiveUse<'a> {
    name: &'a str,
    start: usize,
    end: usize,
    scope: ScopeId,
    use_id: UseId,
    callee_kind: CalleeKind,
    phase: EvalPhase,
}

#[derive(Debug, Clone)]
struct SuperAssignmentParts {
    span: TextRange,
    value_symbol: Option<(Atom, usize, usize)>,
    value_may_be_text: bool,
}

impl OakParser {
    pub fn parse_binding(
        &self,
        source: SourceId,
        text: &str,
    ) -> std::result::Result<ParsedRFile, String> {
        self.parse_binding_with_context(source, text, &OakParseContext::default())
    }

    pub fn parse_binding_with_context(
        &self,
        source: SourceId,
        text: &str,
        context: &OakParseContext,
    ) -> std::result::Result<ParsedRFile, String> {
        if u32::try_from(text.len()).is_err() {
            return Err("source exceeds the 4 GiB text size Air can address".into());
        }
        let parsed = profile::scoped(Probe::ParseSyntax, || {
            parse(text, RParserOptions::default())
        });
        if let Some(error) = parsed.diagnostics().first() {
            return Err(error.message.to_string());
        }
        let root = parsed.tree();
        let value_start = assignment_value_start(&root);
        let index = build_semantic_index(&root, context);
        Ok(with_value_start(
            translate_index(source, text, context, &root, &index)?,
            value_start,
        ))
    }
}

fn used_parameters(index: &SemanticIndex) -> Vec<Atom> {
    let mut used = BTreeSet::new();
    for scope in index.scope_ids() {
        for (_, symbol) in index.symbols(scope).iter() {
            let name = symbol.name();
            if symbol.flags().contains(SymbolFlags::IS_USED)
                && let Some((owner, _, definition)) = index.resolve(name, scope)
                && matches!(definition.kind(), DefinitionKind::Parameter(_))
                && index
                    .scope(owner)
                    .parent()
                    .is_some_and(|file| index.scope(file).parent().is_none())
            {
                used.insert(name);
            }
        }
    }
    used.into_iter().map(Atom::from).collect()
}

const PARENT_FRAME: &str = "parent.frame";
const FRAME_REBINDING_CALLEES: &[&str] = &[
    "assign",
    "delayedAssign",
    "makeActiveBinding",
    "list2env",
    "eval",
    "evalq",
    "local",
    "with",
    "within",
    "rm",
    "remove",
    "environment",
    "sys.frame",
    "sys.frames",
    "sys.function",
    PARENT_FRAME,
    "as.environment",
    "pos.to.env",
    "environment<-",
    "~",
];

fn fetches_functions_by_name(callee: &str) -> bool {
    matches!(
        callee,
        "do.call"
            | "match.fun"
            | "get"
            | "get0"
            | "mget"
            | "dynGet"
            | "getExportedValue"
            | "getFromNamespace"
    )
}

fn fixed_names(
    index: &SemanticIndex,
    expressions: &[AnyRExpression],
    calls: &[CallSite],
    references: &[NameRef],
    package_refs: &[PackageRef],
    effects: &[SyntaxEffect],
    changes_own_frame: impl Fn(&str) -> bool,
) -> FixedNames {
    let named_by_calls = calls.iter().flat_map(|call| {
        let looked_up = fetches_functions_by_name(&call.callee);
        std::iter::once(call.callee.as_str()).chain(
            call.arguments
                .iter()
                .filter(move |_| looked_up)
                .filter_map(|argument| match &argument.value {
                    Some(StaticArg::String(name)) => Some(name.as_str()),
                    _ => None,
                }),
        )
    });
    if named_by_calls
        .chain(references.iter().map(|reference| reference.name.as_str()))
        .chain(
            package_refs
                .iter()
                .map(|reference| reference.symbol.as_str()),
        )
        .any(changes_own_frame)
    {
        return FixedNames::Unknown;
    }
    let mut seen = FxHashSet::default();
    let mut rebound = effects
        .iter()
        .filter(|effect| effect.kind == SyntaxEffectKind::SuperAssignment)
        .filter_map(|effect| effect.target.as_deref().map(Atom::from))
        .chain(
            expressions
                .iter()
                .filter_map(modified_name)
                .map(|name| Atom::from(name.as_str())),
        )
        .collect::<BTreeSet<_>>();
    for scope in index.scope_ids() {
        for (_, definition) in index.definitions(scope).iter() {
            let name = index.symbols(scope).symbol(definition.symbol()).name();
            if !seen.insert(name) || name == ".Class" {
                rebound.insert(name.into());
            }
        }
    }
    FixedNames::AllExcept(rebound)
}

fn pinned_defaults(
    defaults: &[(String, AnyRExpression)],
    fixed: &FixedNames,
) -> Vec<PinnedDefault> {
    defaults
        .iter()
        .filter(|(name, _)| fixed.contains(name))
        .filter_map(|(name, default)| match static_arg_of(default) {
            Some(StaticArg::String(value)) => Some(PinnedDefault {
                name: Atom::from(name.as_str()),
                value,
            }),
            _ => None,
        })
        .collect()
}

fn unchanged_parameters(
    parameters: &[String],
    defaults: &[(String, AnyRExpression)],
    fixed: &FixedNames,
) -> Vec<UnchangedParameter> {
    parameters
        .iter()
        .filter(|name| fixed.contains(name))
        .map(|name| UnchangedParameter {
            name: Atom::from(name.as_str()),
            counted_default: defaults
                .iter()
                .find(|(defaulted, _)| defaulted == name)
                .and_then(|(_, default)| {
                    let text = default.syntax().text_trimmed().to_string();
                    text.strip_suffix('L').unwrap_or(&text).parse().ok()
                }),
        })
        .collect()
}

fn defaults(root: &RRoot) -> Vec<(String, AnyRExpression)> {
    let Some(function) = statement_expressions(&root.statements())
        .find_map(|expression| outer_function(&expression))
    else {
        return Vec::new();
    };
    let Ok(parameters) = function.parameters() else {
        return Vec::new();
    };
    parameters
        .items()
        .iter()
        .filter_map(std::result::Result::ok)
        .filter_map(|parameter| {
            Some((
                parameter_name(&parameter.name().ok()?)?,
                parameter.default()?.value().ok()?,
            ))
        })
        .collect()
}

fn is_dots_element(name: &str) -> bool {
    name.strip_prefix("..")
        .is_some_and(|index| !index.is_empty() && index.bytes().all(|byte| byte.is_ascii_digit()))
}

fn callee_name<'a>(index: &'a SemanticIndex, call: &FunctionCall) -> Option<&'a str> {
    let symbols = index.symbols(call.scope);
    Some(
        symbols
            .symbol(index.uses(call.scope)[call.use_id?].symbol())
            .name(),
    )
}

fn lexical_scope(scope: ScopeId) -> LexicalScopeId {
    LexicalScopeId(scope.into())
}

fn lexical_binding(index: &SemanticIndex, name: &str, scope: ScopeId) -> Option<LexicalBindingId> {
    let (owner, _, _) = index.resolve(name, scope)?;
    Some(LexicalBindingId {
        defining_scope: lexical_scope(owner),
        name: Atom::from(name),
    })
}

fn argument_binding(
    index: &SemanticIndex,
    scope: ScopeId,
    value: Option<&StaticArg>,
) -> Option<LexicalBindingId> {
    match value? {
        StaticArg::Symbol(name) => lexical_binding(index, name, scope),
        StaticArg::String(_) | StaticArg::Logical(_) => None,
    }
}

fn with_value_start(mut parsed: ParsedRFile, value_start: Option<usize>) -> ParsedRFile {
    if let Some(expression) = parsed.facts.expressions.first_mut() {
        expression.assigned_value_start = value_start;
    }
    parsed
}

fn assignment_value_start(root: &RRoot) -> Option<usize> {
    let assignment =
        statement_expressions(&root.statements()).find_map(|expression| match expression {
            AnyRExpression::RBinaryExpression(binary) => Some(binary),
            _ => None,
        })?;
    let operator = assignment.operator().ok()?;
    (operator.text_trimmed() == "<-").then_some(())?;
    Some(text_offset(
        assignment
            .right()
            .ok()?
            .syntax()
            .text_trimmed_range()
            .start(),
    ))
}

fn build_semantic_index(root: &RRoot, context: &OakParseContext) -> SemanticIndex {
    profile::scoped(Probe::ParseIndex, || {
        build_index(root, SlinkerImportsResolver { context })
    })
}

fn translate_index(
    source: SourceId,
    text: &str,
    context: &OakParseContext,
    root: &RRoot,
    index: &SemanticIndex,
) -> Result<ParsedRFile, String> {
    let regions_span = profile::span(Probe::ParseRegions);
    let expressions = expressions(root)?;
    let nodes = IndexedNodes::new(&expressions);
    let function_calls = function_calls(&nodes, index)?;
    let if_regions = if_regions(&nodes, index);
    drop(regions_span);
    let declarations = profile::scoped(Probe::ParseDeclarations, || {
        collect_declarations(&function_calls, context, index)
    });
    let removals = Removals::collect(&function_calls, context, index, &expressions, &declarations);
    let live_uses = collect_live_uses(index, context, &declarations, &removals);
    let values = LocalValues::collect(
        ValueOrigins::new(root, index),
        &function_calls,
        context,
        index,
        &expressions,
        &declarations,
    );

    let calls_by_use = function_calls
        .iter()
        .filter_map(|call| Some(((call.scope, call.use_id?), &call.node)))
        .collect::<CallsByUse<'_>>();

    let mut references = profile::scoped(Probe::ParseReferences, || {
        name_references(&values, index, &calls_by_use, &live_uses)
    });
    let calls_span = profile::span(Probe::ParseCalls);
    let mut live_calls = lexical_calls(&values, index, &calls_by_use, &live_uses);
    let translation = Translation {
        values: &values,
        root,
        nodes: &nodes,
        index,
        declarations: &declarations,
    };
    let mut package_refs = namespace_access_facts(translation, &mut live_calls);
    syntax_call_facts(translation, context, &mut references, &mut live_calls);

    let mut calls = Calls::new(live_calls);
    drop(calls_span);

    let guards_span = profile::span(Probe::ParseGuards);
    let mut guard_regions = if_guard_regions(context, index, &if_regions, &calls);
    apply_guard_regions(&guard_regions, calls.guards_mut());
    let hook_regions = hook_guard_regions(context, &calls);
    apply_guard_regions(&hook_regions, calls.guards_mut());
    guard_regions.extend(hook_regions);
    apply_guard_regions(
        &guard_regions,
        references
            .iter_mut()
            .map(|item| (&item.span, &mut item.guards)),
    );
    apply_guard_regions(
        &guard_regions,
        package_refs
            .iter_mut()
            .map(|item| (&item.span, &mut item.guards)),
    );

    let resource_refs = collect_resources(context, &calls);
    let function_sources = FunctionSources::new(context, index, &nodes, &values, &expressions);
    let active_bindings = collect_active_bindings(
        context,
        &calls,
        &function_sources,
        &expressions,
        &if_regions,
    );
    let option_settings = collect_option_settings(root, context, &calls);
    let replacement_values = collect_replacement_values(&expressions);
    let slot_writes = collect_slot_writes(&expressions);
    let option_reads = collect_option_reads(&expressions, context, index, &calls);
    let namespace_uses =
        collect_namespace_uses(&expressions, &function_sources, &calls, &declarations);
    let returned_frame = function_sources.returned_frame(root, &calls, &declarations);
    let member_calls = collect_member_calls(&expressions, &calls, index);
    drop(guards_span);

    let effects_span = profile::span(Probe::ParseEffects);
    let (mut effects, suppressed_reference_spans) = collect_superassignments(root, index);
    suppress_superassignment_references(&mut effects, &mut references, &suppressed_reference_spans);
    apply_guard_regions(
        &guard_regions,
        effects
            .iter_mut()
            .map(|item| (&item.span, &mut item.guards)),
    );
    drop(effects_span);
    let quoted_names = quoted_names(index, &declarations);
    let texts_with_braces = texts_with_braces(&expressions, &declarations);
    let quoted_local_calls = quoted_local_calls(index, &expressions, &quoted_names);

    let parameters = statement_expressions(&root.statements())
        .find_map(|expression| outer_function(&expression))
        .and_then(|function| function.parameters().ok())
        .map(|parameters| {
            parameters
                .items()
                .iter()
                .filter_map(|parameter| parameter.ok()?.name().ok())
                .filter_map(|name| parameter_name(&name))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let namespace_info_reads = collect_namespace_info_reads(&expressions, &declarations);
    let mut issues = translate_diagnostics(index);
    issues.extend(shadowed_namespace_operators(context, index, &declarations));
    issues.extend(declarations.issues);
    issues.extend(removals.issues);
    let environments = Environments::collect(&expressions, &calls, context);
    issues.extend(contradicted_declarations(
        index,
        &expressions,
        &declarations.declarations,
    ));
    issues.extend(rebound_dispatch_state(index, &expressions, &function_calls));
    issues.extend(shadowed_assignments(context, root, &expressions));
    issues.extend(shadowed_control_forms(
        context,
        &nodes,
        index,
        &calls_by_use,
        &live_uses,
    ));

    let used_parameters = used_parameters(index);
    let changes_a_frame = |name: &str| FRAME_REBINDING_CALLEES.contains(&name);
    let fixed_names_if = |changes: &dyn Fn(&str) -> bool| {
        fixed_names(
            index,
            &expressions,
            &calls,
            &references,
            &package_refs,
            &effects,
            changes,
        )
    };
    let fixed_names = fixed_names_if(&changes_a_frame);
    let contains_functions = index.scope_ids().count() > 2;
    let fixed_in_own_frame = fixed_names_if(&|name| {
        changes_a_frame(name) && (contains_functions || name != PARENT_FRAME)
    });
    resolve_functions_passed_to_parameters(index, root.syntax(), &fixed_names, &mut calls);
    let library_searches_after_unloaded = mark_checked_functions(
        context,
        index,
        &expressions,
        &if_regions,
        &fixed_names,
        &declarations.declarations,
        &mut calls,
    );
    let defaults = defaults(root);
    let pinned_defaults = pinned_defaults(&defaults, &fixed_names);
    let unchanged_parameters = unchanged_parameters(&parameters, &defaults, &fixed_in_own_frame);
    Ok(ParsedRFile {
        source,
        facts: crate::syntax::facts::ParsedFacts {
            expressions: vec![ParsedExpression {
                span: TextRange::new(0, text.len()),
                assigned_value_start: None,
                frame: outer_frame(index),
                parameters: parameters.into_iter().map(Atom::from).collect(),
                used_parameters,
                pinned_defaults,
                unchanged_parameters,
                fixed_names,
                references: exact(references),
                quoted_names,
                texts_with_braces,
                quoted_local_calls,
                package_refs: exact(package_refs),
                resource_refs: exact(resource_refs),
                calls,
                active_bindings,
                option_settings,
                option_reads,
                replacement_values,
                slot_writes,
                effects: exact(effects),
                namespace_info_reads,
                library_searches_after_unloaded,
                returned_calls: returned_calls(context, index, root),
                namespace_uses,
                returned_frame,
                environments,
                member_calls,
            }],
            issues,
            scope_parents: index
                .scope_ids()
                .map(|scope| index.scope(scope).parent().map(lexical_scope))
                .collect(),
            error_message_code: error_message_code(index, &declarations.declarations),
            declarations: exact(declarations.declarations),
        },
    })
}

fn quoted_names(index: &SemanticIndex, declarations: &Declarations) -> Vec<QuotedName> {
    index
        .quoted_names()
        .iter()
        .map(|quoted| QuotedName {
            package: quoted.package.as_deref().map(PackageName::from),
            name: BindingName::from(quoted.name.as_str()),
            span: TextRange::new(
                text_offset(quoted.range.start()),
                text_offset(quoted.range.end()),
            ),
        })
        .filter(|quoted| !declarations.is_inert(quoted.span.start))
        .collect()
}

fn outer_frame(index: &SemanticIndex) -> Option<FunctionFrame> {
    let scope = index
        .scope_ids()
        .find(|&scope| index.scope(scope).parent().is_some())?;
    Some(FunctionFrame {
        scope: lexical_scope(scope),
        defines_names: index.definitions(scope).iter().next().is_some(),
    })
}

fn exact<T>(mut values: Vec<T>) -> Vec<T> {
    values.shrink_to_fit();
    values
}

fn collect_live_uses<'a>(
    index: &'a SemanticIndex,
    context: &OakParseContext,
    declarations: &Declarations,
    removals: &Removals,
) -> Vec<LiveUse<'a>> {
    let mut live_uses = Vec::new();
    let syntax_uses = index
        .calls()
        .iter()
        .filter(|call| call.kind != CallKind::Function)
        .filter_map(|call| Some((call.scope, call.use_id?)))
        .collect::<FxHashSet<_>>();

    for scope in index.scope_ids() {
        let phase = phase_for_scope(index, scope);
        for (use_id, use_site) in index.uses(scope).iter() {
            if syntax_uses.contains(&(scope, use_id))
                || declarations.is_inert(text_offset(use_site.range().start()))
            {
                continue;
            }
            let symbol = index.symbols(scope).symbol(use_site.symbol());
            let name = symbol.name();
            if is_dots_element(name) || is_return_keyword(index, context, name, scope, use_id) {
                continue;
            }
            let range = use_site.range();
            let start = text_offset(range.start());
            let end = text_offset(range.end());
            let mut live_use = LiveUse {
                name,
                start,
                end,
                scope,
                use_id,
                callee_kind: callee_kind_with_shared_names(index, context, name, scope, use_id),
                phase,
            };
            if live_use.callee_kind == CalleeKind::DefinitelyLexical
                && removals.may_unbind(index, &live_use)
            {
                live_use.callee_kind = CalleeKind::ConditionalFallthrough;
            }
            live_uses.push(live_use);
        }
    }
    live_uses
}

fn is_function_local(index: &SemanticIndex, name: &str, scope: ScopeId) -> bool {
    index
        .resolve(name, scope)
        .is_some_and(|(owner, ..)| index.scope(owner).parent().is_some())
}

fn callee_kind(index: &SemanticIndex, scope: ScopeId, use_id: UseId) -> CalleeKind {
    if index.use_is_bound(scope, use_id) {
        CalleeKind::DefinitelyLexical
    } else if index.reaching_definitions(scope, use_id).next().is_some() {
        CalleeKind::ConditionalFallthrough
    } else {
        CalleeKind::DefinitelyExternal
    }
}

fn callee_kind_with_shared_names(
    index: &SemanticIndex,
    context: &OakParseContext,
    name: &str,
    scope: ScopeId,
    use_id: UseId,
) -> CalleeKind {
    match callee_kind(index, scope, use_id) {
        CalleeKind::DefinitelyLexical
            if is_function_local(index, name, scope) && !context.resolves_to_base(name) =>
        {
            CalleeKind::ConditionalFallthrough
        }
        kind => kind,
    }
}

fn is_return_keyword(
    index: &SemanticIndex,
    context: &OakParseContext,
    name: &str,
    scope: ScopeId,
    use_id: UseId,
) -> bool {
    name == "return"
        && context.resolves_to_base(name)
        && index.reaching_definitions(scope, use_id).next().is_none()
}

fn name_references(
    values: &LocalValues<'_>,
    index: &SemanticIndex,
    calls_by_use: &CallsByUse<'_>,
    live_uses: &[LiveUse<'_>],
) -> Vec<NameRef> {
    live_uses
        .iter()
        .filter_map(|live_use| {
            let call = calls_by_use.get(&(live_use.scope, live_use.use_id));
            let masked =
                index.is_data_masked(index.uses(live_use.scope)[live_use.use_id].range().start());
            let kind = match live_use.callee_kind {
                CalleeKind::DefinitelyLexical
                    if call.is_some()
                        && !only_closures(&values.of_use(live_use.scope, live_use.use_id)) =>
                {
                    NameRefKind::MaybeLocal
                }
                CalleeKind::DefinitelyLexical => return None,
                CalleeKind::DefinitelyExternal | CalleeKind::ConditionalFallthrough if masked => {
                    NameRefKind::MaybeLocal
                }
                CalleeKind::DefinitelyExternal => NameRefKind::External,
                CalleeKind::ConditionalFallthrough => NameRefKind::ConditionalFallthrough,
            };
            Some(NameRef {
                name: BindingName::from(live_use.name),
                kind,
                phase: live_use.phase,
                guards: Vec::new(),
                span: TextRange::new(live_use.start, live_use.end),
            })
        })
        .collect()
}

fn collect_slot_writes(expressions: &[AnyRExpression]) -> Vec<TextRange> {
    expressions
        .iter()
        .filter_map(replacement_target)
        .filter(|target| {
            target.syntax().descendants().any(|node| {
                RExtractExpression::cast(node)
                    .and_then(|extraction| extraction.operator().ok())
                    .is_some_and(|operator| operator.text_trimmed() == "@")
            })
        })
        .map(|target| ast_span(&target))
        .collect()
}

fn collect_replacement_values(expressions: &[AnyRExpression]) -> Vec<ReplacementValue> {
    expressions
        .iter()
        .filter_map(|expression| {
            let AnyRExpression::RBinaryExpression(assignment) = expression else {
                return None;
            };
            let (left, right) = (assignment.left().ok()?, assignment.right().ok()?);
            let (target, value) = match assignment.operator().ok()?.text_trimmed() {
                "<-" | "=" | "<<-" => (left, right),
                "->" | "->>" => (right, left),
                _ => return None,
            };
            matches!(target, AnyRExpression::RCall(_)).then(|| ReplacementValue {
                target: ast_span(&target),
                span: ast_span(&value),
                value: static_arg_of(&value),
            })
        })
        .collect()
}

fn lexical_calls(
    values: &LocalValues<'_>,
    index: &SemanticIndex,
    calls_by_use: &CallsByUse<'_>,
    live_uses: &[LiveUse<'_>],
) -> Vec<CallSite> {
    let mut live_calls = Vec::new();

    for live_use in live_uses {
        let Some(&raw) = calls_by_use.get(&(live_use.scope, live_use.use_id)) else {
            continue;
        };
        let Some(arguments) = call_arguments(values, index, live_use.scope, raw) else {
            continue;
        };
        live_calls.push(CallSite {
            callee: Atom::from(live_use.name),
            callee_kind: live_use.callee_kind,
            callee_functions: called_functions(&values.of_use(live_use.scope, live_use.use_id)),
            qualification: None,
            arguments,
            scope: lexical_scope(live_use.scope),
            phase: live_use.phase,
            guards: Vec::new(),
            span: TextRange::new(node_range(raw).start, node_range(raw).end),
        });
    }
    live_calls
}

type CallsByUse<'a> = FxHashMap<(ScopeId, UseId), &'a RCall>;

#[derive(Clone, Copy)]
struct Translation<'a> {
    values: &'a LocalValues<'a>,
    root: &'a RRoot,
    nodes: &'a IndexedNodes<'a>,
    index: &'a SemanticIndex,
    declarations: &'a Declarations,
}

fn syntax_call_facts(
    translation: Translation<'_>,
    context: &OakParseContext,
    references: &mut Vec<NameRef>,
    live_calls: &mut Vec<CallSite>,
) {
    let Translation {
        nodes,
        values,
        index,
        declarations,
        ..
    } = translation;
    for call in index.calls() {
        if call.kind != CallKind::Operation {
            continue;
        }
        let Some(use_id) = call.use_id else {
            continue;
        };
        let node = nodes.of(call);
        let span = ast_span(node);
        if declarations.is_inert(span.start) {
            continue;
        }
        let (callee, callee_range) = syntax_callee(index, call.scope, use_id);
        let callee_kind = callee_kind_with_shared_names(index, context, callee, call.scope, use_id);
        let phase = phase_for_scope(index, call.scope);
        let reference = match callee_kind {
            CalleeKind::DefinitelyLexical => None,
            CalleeKind::ConditionalFallthrough => Some(NameRefKind::ConditionalFallthrough),
            CalleeKind::DefinitelyExternal => (callee.starts_with('%')
                || matches!(node, AnyRExpression::RCall(_))
                || !context.resolves_to_base(callee))
            .then_some(NameRefKind::External),
        };
        if let Some(kind) = reference {
            references.push(NameRef {
                name: BindingName::from(callee),
                kind,
                phase,
                guards: Vec::new(),
                span: TextRange::new(callee_range.start, callee_range.end),
            });
        }
        let arguments = match node {
            AnyRExpression::RBinaryExpression(binary) => {
                let (Ok(left), Ok(right)) = (binary.left(), binary.right()) else {
                    continue;
                };
                [left, right]
                    .map(|operand| {
                        let value = static_arg_of(&operand);
                        CallArgument {
                            binding: argument_binding(index, call.scope, value.as_ref()),
                            value,
                            name: None,
                            span: Some(ast_span(&operand)),
                            functions: None,
                            is_function_literal: false,
                            is_checked_function: false,
                        }
                    })
                    .into()
            }
            AnyRExpression::RCall(target) => {
                match call_arguments(values, index, call.scope, target) {
                    Some(arguments) => arguments,
                    None => continue,
                }
            }
            _ => Box::default(),
        };
        live_calls.push(CallSite {
            callee: Atom::from(callee),
            callee_kind,
            callee_functions: called_functions(&values.of_use(call.scope, use_id)),
            qualification: None,
            arguments,
            scope: lexical_scope(call.scope),
            phase,
            guards: Vec::new(),
            span,
        });
    }
}

fn syntax_callee(index: &SemanticIndex, scope: ScopeId, use_id: UseId) -> (&str, TextRange) {
    let use_site = &index.uses(scope)[use_id];
    let range = use_site.range();
    (
        index.symbols(scope).symbol(use_site.symbol()).name(),
        TextRange::new(text_offset(range.start()), text_offset(range.end())),
    )
}

fn shadowed_control_forms(
    context: &OakParseContext,
    nodes: &IndexedNodes<'_>,
    index: &SemanticIndex,
    calls_by_use: &CallsByUse<'_>,
    live_uses: &[LiveUse<'_>],
) -> Vec<SemanticIssue> {
    let issue = |name: &str, span| SemanticIssue {
        kind: SemanticIssueKind::UnsupportedControl,
        message: format!(
            "shadowed `{name}` control form has no established callee/evaluation contract"
        ),
        span: Some(span),
    };
    let forms = index
        .calls()
        .iter()
        .filter(|call| call.kind == CallKind::Control)
        .filter_map(|call| {
            let use_id = call.use_id?;
            let (name, _) = syntax_callee(index, call.scope, use_id);
            let is_base = context.resolves_to_base(name)
                && callee_kind(index, call.scope, use_id) == CalleeKind::DefinitelyExternal;
            (!is_base).then(|| issue(name, ast_span(nodes.of(call))))
        });
    let returns = live_uses
        .iter()
        .filter(|live_use| live_use.name == "return")
        .filter_map(|live_use| calls_by_use.get(&(live_use.scope, live_use.use_id)))
        .map(|call| issue("return", ast_span(*call)));
    forms.chain(returns).collect()
}

fn shadowed_assignments(
    context: &OakParseContext,
    root: &RRoot,
    expressions: &[AnyRExpression],
) -> Vec<SemanticIssue> {
    expressions
        .iter()
        .filter_map(|expression| {
            let AnyRExpression::RBinaryExpression(assignment) = expression else {
                return None;
            };
            let name = match assignment.operator().ok()?.text_trimmed() {
                "=" => "=",
                "<-" | "->" => "<-",
                "<<-" | "->>" => "<<-",
                _ => return None,
            };
            let runs_after_install = || {
                !statement_expressions(&root.statements())
                    .any(|statement| statement.syntax() == expression.syntax())
            };
            (!context.resolves_to_base(name) && runs_after_install()).then(|| SemanticIssue {
                kind: SemanticIssueKind::UnsupportedControl,
                message: format!(
                    "`{name}` is not base R's here, so slinker cannot tell what this assignment does"
                ),
                span: Some(ast_span(expression)),
            })
        })
        .collect()
}

fn suppress_superassignment_references(
    effects: &mut [SyntaxEffect],
    references: &mut Vec<NameRef>,
    suppressed_reference_spans: &[(Atom, usize, usize)],
) {
    let is_suppressed = |reference: &NameRef, (name, start, end): &(Atom, usize, usize)| {
        reference.name == *name && reference.span.start == *start && reference.span.end == *end
    };
    for effect in effects.iter_mut() {
        let span = &effect.span;
        let free = |symbol: &Atom| {
            suppressed_reference_spans.iter().any(|value| {
                value.0 == *symbol
                    && span.start <= value.1
                    && value.2 <= span.end
                    && references
                        .iter()
                        .any(|reference| is_suppressed(reference, value))
            })
        };
        if !effect.value_symbol.as_ref().is_some_and(free) {
            effect.value_symbol = None;
        }
    }
    references.retain(|reference| {
        !suppressed_reference_spans
            .iter()
            .any(|value| is_suppressed(reference, value))
    });
}

fn ast_span(node: &impl AstNode<Language = air_r_syntax::RLanguage>) -> TextRange {
    let range = node.syntax().text_trimmed_range();
    TextRange::new(text_offset(range.start()), text_offset(range.end()))
}

fn phase_for_scope(index: &SemanticIndex, scope: ScopeId) -> EvalPhase {
    if index.scope_is_eager(scope) {
        EvalPhase::Materialization
    } else {
        EvalPhase::Runtime
    }
}

fn text_offset(offset: impl Into<u32>) -> usize {
    offset.into() as usize
}

fn collect_resources(context: &OakParseContext, calls: &[CallSite]) -> Vec<ResourceRef> {
    let mut resources = Vec::new();
    for call in calls {
        if call.callee != "system.file" || !is_base_call(context, call) {
            continue;
        }
        if !call
            .arguments
            .iter()
            .any(|argument| argument.name.as_deref() == Some("package"))
        {
            continue;
        }
        let package = named_static_string(&call.arguments, "package").map_or_else(
            || {
                ResourcePackage::Computed(
                    call.arguments
                        .iter()
                        .find(|argument| argument.name.as_deref() == Some("package"))
                        .and_then(|argument| argument.binding.clone()),
                )
            },
            ResourcePackage::Literal,
        );
        resources.push(ResourceRef {
            package,
            arguments: resource_arguments(&call.arguments)
                .unwrap_or(ResourceArguments::Unsupported),
            guards: call.guards.clone(),
            scope: call.scope,
            span: TextRange::new(call.span.start, call.span.end),
        });
    }
    resources
}

fn collect_superassignments(
    root: &RRoot,
    index: &SemanticIndex,
) -> (Vec<SyntaxEffect>, Vec<(Atom, usize, usize)>) {
    let mut effects = Vec::new();
    let mut suppressed = Vec::new();
    let mut seen = BTreeSet::new();

    for scope in index.scope_ids() {
        for (_definition_id, definition) in index.definitions(scope).iter() {
            if !matches!(definition.kind(), DefinitionKind::SuperAssignment(_)) {
                continue;
            }
            let target = index
                .symbols(scope)
                .symbol(definition.symbol())
                .name()
                .to_owned();
            let range = definition.range();
            let target_start = text_offset(range.start());
            let target_end = text_offset(range.end());
            if !seen.insert(target_start) {
                continue;
            }
            let (site, _) = index.scope_at(range.start());
            let parts = superassignment_parts(root, definition.kind(), target_start, target_end);
            let value_may_be_text = parts.as_ref().is_none_or(|parts| parts.value_may_be_text);
            let (span_start, span_end, value_symbol) = match parts {
                Some(parts) => {
                    if let Some((name, start, end)) = &parts.value_symbol {
                        suppressed.push((name.clone(), *start, *end));
                    }
                    (
                        parts.span.start,
                        parts.span.end,
                        parts.value_symbol.map(|(name, _, _)| name),
                    )
                }
                None => (target_start, target_end, None),
            };
            let target_enclosing_local = index.super_target(range).is_some_and(|target| {
                target.is_bound && index.scope(target.scope).kind() == ScopeKind::Function
            });
            effects.push(SyntaxEffect {
                kind: SyntaxEffectKind::SuperAssignment,
                target: Some(Atom::from(target)),
                target_enclosing_local,
                value_symbol,
                value_may_be_text,
                phase: phase_for_scope(index, site),
                guards: Vec::new(),
                span: TextRange::new(span_start, span_end),
            });
        }
    }
    (effects, suppressed)
}

fn translate_diagnostics(index: &SemanticIndex) -> Vec<SemanticIssue> {
    let span = |range: biome_rowan::TextRange| {
        TextRange::new(text_offset(range.start()), text_offset(range.end()))
    };
    index
        .diagnostics()
        .iter()
        .filter_map(|diagnostic| {
            let (kind, message, span) = match diagnostic {
                SemanticDiagnostic::AmbiguousCalleeResolution {
                    name,
                    call_range,
                    reason,
                } => (
                    SemanticIssueKind::AmbiguousEffect,
                    format!("Oak could not prove one evaluation effect for `{name}`: {reason:?}"),
                    Some(span(*call_range)),
                ),
                SemanticDiagnostic::AmbiguousAttachOrder { packages, range } => (
                    SemanticIssueKind::AmbiguousAttachOrder,
                    format!(
                        "Oak found path-dependent search-path attachment order for {}",
                        packages.join(", ")
                    ),
                    Some(span(*range)),
                ),
                SemanticDiagnostic::UninstalledPackage { package, range } => (
                    SemanticIssueKind::UninstalledPackage,
                    format!("Oak could not resolve attached package `{package}`"),
                    Some(span(*range)),
                ),
                SemanticDiagnostic::SourceCycle => (
                    SemanticIssueKind::SourceCycle,
                    "Oak detected a source() cycle while building semantic imports".into(),
                    None,
                ),
                SemanticDiagnostic::AmbiguousSuperAssignment { .. }
                | SemanticDiagnostic::LockedSuperAssignment { .. } => return None,
            };
            Some(SemanticIssue {
                kind,
                message,
                span,
            })
        })
        .collect()
}

fn static_first_string(call: &CallSite) -> Option<&str> {
    match call.static_arg(0)? {
        StaticArg::String(value) => Some(value),
        StaticArg::Symbol(_) | StaticArg::Logical(_) => None,
    }
}

fn named_static_string(arguments: &[CallArgument], name: &str) -> Option<String> {
    arguments.iter().find_map(|argument| {
        (argument.name.as_deref() == Some(name)).then(|| match &argument.value {
            Some(StaticArg::String(value)) => Some(value.as_str().to_owned()),
            _ => None,
        })?
    })
}

fn resource_arguments(arguments: &[CallArgument]) -> Option<ResourceArguments> {
    let mut parts = Vec::new();
    let mut package_seen = false;
    let mut must_work = None;
    for argument in arguments {
        match argument.name.as_deref() {
            None => match &argument.value {
                Some(StaticArg::String(value)) => {
                    if !value.is_empty() {
                        parts.push(value.as_str());
                    }
                }
                _ => return None,
            },
            Some("package") if !package_seen => package_seen = true,
            Some("mustWork") if must_work.is_none() => {
                let Some(StaticArg::Logical(value)) = argument.value else {
                    return None;
                };
                must_work = Some(value);
            }
            _ => return None,
        }
    }
    Some(ResourceArguments::Static {
        path: parts.join("/"),
        must_work: must_work.unwrap_or(false),
    })
}

fn call_arguments(
    values: &LocalValues<'_>,
    index: &SemanticIndex,
    scope: ScopeId,
    call: &RCall,
) -> Option<Box<[CallArgument]>> {
    let mut arguments = call
        .arguments()
        .ok()?
        .items()
        .iter()
        .map(|argument| {
            let argument = argument.ok()?;
            let value = argument.value();
            let static_value = value.as_ref().and_then(static_arg_of);
            Some(CallArgument {
                binding: argument_binding(index, scope, static_value.as_ref()),
                value: static_value,
                name: argument
                    .name_clause()
                    .and_then(|clause| clause.name().ok())
                    .and_then(|name| census::argument_name(&name))
                    .map(Atom::from),
                span: value.as_ref().map(ast_span),
                functions: value
                    .as_ref()
                    .and_then(|value| function_origins(&values.of(value))),
                is_function_literal: matches!(
                    value,
                    Some(
                        AnyRExpression::RFunctionDefinition(_)
                            | AnyRExpression::RNamespaceExpression(_)
                    )
                ),
                is_checked_function: false,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    if arguments
        .last()
        .is_some_and(|argument| argument.name.is_none() && argument.span.is_none())
    {
        arguments.pop();
    }
    Some(arguments.into())
}

fn called_functions(origins: &Origins) -> Option<Box<[CalledFunction]>> {
    origins_as(
        origins,
        |value| match value {
            AnyRExpression::RCall(_) => Some(CalledFunction::Returned(ast_span(value))),
            _ => written_function(value).map(CalledFunction::Written),
        },
        CalledFunction::Written,
    )
}

fn function_origins(origins: &Origins) -> Option<Box<[FunctionOrigin]>> {
    origins_as(origins, written_function, |origin| origin)
}

fn written_function(value: &AnyRExpression) -> Option<FunctionOrigin> {
    match value {
        AnyRExpression::RFunctionDefinition(_) => Some(FunctionOrigin::Literal),
        AnyRExpression::RNamespaceExpression(_) => callable_name(value).map(FunctionOrigin::Named),
        _ => None,
    }
}

fn origins_as<T>(
    origins: &Origins,
    expression: impl Fn(&AnyRExpression) -> Option<T>,
    name: impl Fn(FunctionOrigin) -> T,
) -> Option<Box<[T]>> {
    if !origins.is_complete {
        return None;
    }
    let written = origins.expressions.iter().map(expression);
    let free = origins.free_names.iter().map(|free| {
        Some(name(FunctionOrigin::Named(CallableName {
            package: None,
            name: free.as_str().into(),
        })))
    });
    let functions = written.chain(free).collect::<Option<Vec<_>>>()?;
    (!functions.is_empty()).then(|| functions.into())
}

fn only_closures(origins: &Origins) -> bool {
    origins.is_complete
        && origins.free_names.is_empty()
        && !origins.expressions.is_empty()
        && origins
            .expressions
            .iter()
            .all(|value| matches!(value, AnyRExpression::RFunctionDefinition(_)))
}

fn superassignment_parts(
    root: &RRoot,
    kind: &DefinitionKind,
    target_start: usize,
    target_end: usize,
) -> Option<SuperAssignmentParts> {
    let DefinitionKind::SuperAssignment(assignment) = kind else {
        return None;
    };
    let expression = assigned_value(&assignment.to_node(root.syntax()))?;
    let value = node_range(&expression);
    let span = TextRange::new(value.start.min(target_start), value.end.max(target_end));
    let value_symbol = match static_arg_of(&expression) {
        Some(StaticArg::Symbol(name)) => Some((name, value.start, value.end)),
        _ => None,
    };
    let value_may_be_text = match &expression {
        AnyRExpression::AnyRValue(value) => matches!(value, AnyRValue::RStringValue(_)),
        AnyRExpression::RFunctionDefinition(_)
        | AnyRExpression::RNullExpression(_)
        | AnyRExpression::RTrueExpression(_)
        | AnyRExpression::RFalseExpression(_) => false,
        _ => true,
    };
    Some(SuperAssignmentParts {
        span,
        value_symbol,
        value_may_be_text,
    })
}

pub(super) fn outer_function(
    expression: &AnyRExpression,
) -> Option<air_r_syntax::RFunctionDefinition> {
    match expression {
        AnyRExpression::RFunctionDefinition(function) => Some(function.clone()),
        AnyRExpression::RBinaryExpression(binary)
            if binary
                .operator()
                .is_ok_and(|operator| operator.text_trimmed() == "<-") =>
        {
            match binary.right().ok()? {
                AnyRExpression::RFunctionDefinition(function) => Some(function),
                _ => None,
            }
        }
        _ => None,
    }
}
