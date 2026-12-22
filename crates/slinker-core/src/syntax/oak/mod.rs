use crate::package::{Atom, BindingName};
use crate::profile::{self, Probe};
use crate::syntax::facts::{
    CallArgument, CallSite, CalleeKind, EvalPhase, LexicalBindingId, LexicalScopeId, NameRef,
    NameRefKind, ParsedExpression, ParsedRFile, PinnedDefault, ResourceArguments, ResourcePackage,
    ResourceRef, SemanticIssue, SemanticIssueKind, StaticArg, SyntaxEffect, SyntaxEffectKind,
};
use crate::syntax::source::{SourceId, Span, TextRange};
use air_r_parser::{RParserOptions, parse};
use air_r_syntax::{AnyRExpression, RCall, RRoot};
use biome_rowan::{AstNode, AstSeparatedList};
use oak_semantic::build_index;
use oak_semantic::semantic_index::{
    CallKind, DefinitionKind, ScopeId, ScopeKind, SemanticDiagnostic, SemanticIndex, UseId,
};
use std::collections::{BTreeSet, HashMap, HashSet};

mod census;
use census::{
    FunctionCall, IfRegion, assignment_of, expressions, function_calls, if_regions,
    is_replacement_target, node_name, node_range, parameter_name, statement_expressions,
    static_arg_of,
};
mod context;
mod declarations;
mod guards;
mod namespace;
mod proofs;
#[cfg(test)]
#[path = "../../../tests/unit/syntax/oak/parser.rs"]
mod tests;

pub use context::OakParseContext;
pub(crate) use context::SharedNames;
pub(crate) use context::{NamespaceImportResolution, NamespaceImports};

use context::SlinkerImportsResolver;
use declarations::{Declarations, collect_declarations, sole_positional_argument};
use guards::{
    apply_guard_regions_to_calls, apply_guard_regions_to_effects,
    apply_guard_regions_to_package_refs, apply_guard_regions_to_references, hook_guard_regions,
    if_guard_regions,
};
use namespace::{
    collect_active_bindings, collect_namespace_aliases, collect_namespace_info_reads,
    collect_namespace_uses, namespace_access_facts,
};
use proofs::is_base_call;

#[derive(Debug, Default, Clone, Copy)]
pub struct OakParser;

#[derive(Debug, Clone)]
struct LiveUse {
    name: String,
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

fn data_mask_ranges(
    context: &OakParseContext,
    index: &SemanticIndex,
    calls: &[FunctionCall],
) -> Vec<std::ops::Range<usize>> {
    calls
        .iter()
        .filter(|call| {
            callee_name(index, call).is_some_and(|callee| {
                matches!(callee, "with" | "within" | "subset" | "transform")
                    && context.resolves_to_base(callee)
            })
        })
        .filter_map(|call| call.node.arguments().ok())
        .flat_map(|arguments| {
            arguments
                .items()
                .iter()
                .skip(1)
                .filter_map(|argument| argument.ok()?.value())
                .map(|value| {
                    let range = value.syntax().text_trimmed_range();
                    text_offset(range.start())..text_offset(range.end())
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

fn used_parameters(index: &SemanticIndex) -> Vec<String> {
    let mut used = BTreeSet::new();
    for scope in index.scope_ids() {
        for (_, use_site) in index.uses(scope).iter() {
            let name = index.symbols(scope).symbol(use_site.symbol()).name();
            if let Some((owner, _, definition)) = index.resolve(name, scope)
                && matches!(definition.kind(), DefinitionKind::Parameter(_))
                && index
                    .scope(owner)
                    .parent()
                    .is_some_and(|file| index.scope(file).parent().is_none())
            {
                used.insert(name.to_owned());
            }
        }
    }
    used.into_iter().collect()
}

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
    "environment",
    "sys.frame",
    "sys.frames",
    "sys.function",
    "parent.frame",
    "as.environment",
    "pos.to.env",
    "environment<-",
];

fn pinned_defaults(
    root: &RRoot,
    index: &SemanticIndex,
    calls: &[CallSite],
    effects: &[SyntaxEffect],
) -> Vec<PinnedDefault> {
    let Some(function) = statement_expressions(&root.statements())
        .find_map(|expression| outer_function(&expression))
    else {
        return Vec::new();
    };
    if calls
        .iter()
        .any(|call| FRAME_REBINDING_CALLEES.contains(&call.callee.as_str()))
    {
        return Vec::new();
    }
    let Ok(parameters) = function.parameters() else {
        return Vec::new();
    };
    parameters
        .items()
        .iter()
        .filter_map(std::result::Result::ok)
        .filter_map(|parameter| {
            let name = parameter_name(&parameter.name().ok()?)?;
            let default = parameter.default()?.value().ok()?;
            let Some(StaticArg::String(value)) = static_arg_of(&default) else {
                return None;
            };
            let rebound = effects.iter().any(|effect| {
                effect.kind == SyntaxEffectKind::SuperAssignment
                    && effect.target.as_deref() == Some(name.as_str())
            });
            (!rebound && definition_count(index, &name) == 1).then_some(PinnedDefault {
                name: Atom::from(name),
                value,
            })
        })
        .collect()
}

fn definition_count(index: &SemanticIndex, name: &str) -> usize {
    index
        .scope_ids()
        .map(|scope| {
            index
                .definitions(scope)
                .iter()
                .filter(|(_, definition)| {
                    index.symbols(scope).symbol(definition.symbol()).name() == name
                })
                .count()
        })
        .sum()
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

struct LexicalScopes {
    ids: HashMap<ScopeId, LexicalScopeId>,
    parents: Vec<Option<LexicalScopeId>>,
}

impl LexicalScopes {
    fn new(index: &SemanticIndex) -> Self {
        let ids = index
            .scope_ids()
            .enumerate()
            .map(|(position, scope)| {
                let position =
                    u32::try_from(position).expect("Air scopes are bounded by its u32 text size");
                (scope, LexicalScopeId(position))
            })
            .collect::<HashMap<_, _>>();
        let parents = index
            .scope_ids()
            .map(|scope| index.scope(scope).parent().map(|parent| ids[&parent]))
            .collect();
        Self { ids, parents }
    }

    fn at(&self, index: &SemanticIndex, offset: usize) -> (ScopeId, LexicalScopeId) {
        let offset = u32::try_from(offset).expect("offsets lie within text Air accepted");
        let (scope, _) = index.scope_at(offset.into());
        (scope, self.ids[&scope])
    }

    fn binding(
        &self,
        index: &SemanticIndex,
        name: &str,
        scope: ScopeId,
    ) -> Option<LexicalBindingId> {
        index
            .resolve(name, scope)
            .map(|(owner, _, _)| LexicalBindingId {
                defining_scope: self.ids[&owner],
                name: Atom::from(name),
            })
    }

    fn definition_count(&self, index: &SemanticIndex, binding: &LexicalBindingId) -> usize {
        index
            .scope_ids()
            .filter(|scope| self.ids[scope] == binding.defining_scope)
            .flat_map(|scope| {
                index
                    .definitions(scope)
                    .iter()
                    .map(move |(_, definition)| index.symbols(scope).symbol(definition.symbol()))
            })
            .filter(|symbol| symbol.name() == binding.name.as_str())
            .count()
    }

    fn argument_binding(
        &self,
        index: &SemanticIndex,
        scope: ScopeId,
        value: Option<&StaticArg>,
    ) -> Option<LexicalBindingId> {
        match value {
            Some(StaticArg::Symbol(name)) => self.binding(index, name, scope),
            Some(StaticArg::String(_) | StaticArg::Logical(_)) | None => None,
        }
    }
}

fn with_value_start(mut parsed: ParsedRFile, value_start: Option<usize>) -> ParsedRFile {
    if let Some(expression) = parsed.expressions.first_mut() {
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
    let scopes = LexicalScopes::new(index);
    let (expressions, function_calls, if_regions) = profile::scoped(Probe::ParseRegions, || {
        Ok::<_, String>((
            expressions(root)?,
            function_calls(root, index)?,
            if_regions(root, index),
        ))
    })?;
    let declarations = profile::scoped(Probe::ParseDeclarations, || {
        collect_declarations(&source, &function_calls, context, index, &scopes)
    });
    let live_uses = collect_live_uses(index, context, &declarations);

    let calls_by_use = function_calls
        .iter()
        .filter_map(|call| Some(((call.scope, call.use_id?), &call.node)))
        .collect::<CallsByUse<'_>>();

    let mut references = profile::scoped(Probe::ParseReferences, || {
        name_references(
            &source,
            context,
            root,
            index,
            &function_calls,
            &calls_by_use,
            &live_uses,
        )
    });
    let calls_span = profile::span(Probe::ParseCalls);
    let mut live_calls = lexical_calls(&source, root, index, &scopes, &calls_by_use, &live_uses);
    let translation = Translation {
        source: &source,
        root,
        index,
        scopes: &scopes,
        declarations: &declarations,
        function_calls: &function_calls,
    };
    let mut package_refs = namespace_access_facts(translation, &live_uses, &mut live_calls)?;
    syntax_call_facts(translation, context, &mut references, &mut live_calls);

    deduplicate_calls(&mut live_calls);
    drop(calls_span);

    let guards_span = profile::span(Probe::ParseGuards);
    let mut guard_regions = if_guard_regions(context, index, &if_regions, &live_calls);
    apply_guard_regions_to_references(&guard_regions, &mut references);
    apply_guard_regions_to_package_refs(&guard_regions, &mut package_refs);
    apply_guard_regions_to_calls(&guard_regions, &mut live_calls);

    let hook_regions = hook_guard_regions(context, &live_calls);
    apply_guard_regions_to_references(&hook_regions, &mut references);
    apply_guard_regions_to_package_refs(&hook_regions, &mut package_refs);
    apply_guard_regions_to_calls(&hook_regions, &mut live_calls);
    guard_regions.extend(hook_regions);

    let resource_refs = collect_resources(source, context, &live_calls);
    let namespace_aliases = collect_namespace_aliases(root, index, &scopes, &live_calls);
    let active_bindings = collect_active_bindings(
        source,
        context,
        &live_calls,
        index,
        &scopes,
        &namespace_aliases,
        &if_regions,
    );
    let namespace_uses = collect_namespace_uses(
        source,
        &expressions,
        index,
        &scopes,
        &live_calls,
        &declarations,
        &namespace_aliases,
    );
    drop(guards_span);

    let effects_span = profile::span(Probe::ParseEffects);
    let (mut effects, suppressed_reference_spans) = collect_superassignments(source, root, index);
    suppress_superassignment_references(&mut effects, &mut references, &suppressed_reference_spans);
    apply_guard_regions_to_effects(&guard_regions, &mut effects);
    drop(effects_span);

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
    let namespace_info_reads = collect_namespace_info_reads(source, &expressions, &declarations);
    let calls: Vec<CallSite> = live_calls;
    let mut issues = translate_diagnostics(source, index);
    issues.extend(declarations.issues);
    issues.extend(shadowed_control_forms(
        &source,
        context,
        root,
        index,
        &calls_by_use,
        &live_uses,
    ));

    let used_parameters = used_parameters(index);
    let pinned_defaults = pinned_defaults(root, index, &calls, &effects);
    Ok(ParsedRFile {
        expressions: vec![ParsedExpression {
            span: Span::new(source, 0, text.len()),
            assigned_value_start: None,
            parameters: parameters.into_iter().map(Atom::from).collect(),
            used_parameters: used_parameters.into_iter().map(Atom::from).collect(),
            pinned_defaults,
            references: exact(references),
            package_refs: exact(package_refs),
            resource_refs: exact(resource_refs),
            calls: exact(calls),
            active_bindings,
            effects: exact(effects),
            namespace_info_reads,
            namespace_uses,
        }],
        issues,
        scope_parents: exact(scopes.parents),
        declarations: exact(declarations.declarations),
    })
}

fn exact<T>(mut values: Vec<T>) -> Vec<T> {
    values.shrink_to_fit();
    values
}

fn collect_live_uses(
    index: &SemanticIndex,
    context: &OakParseContext,
    declarations: &Declarations,
) -> Vec<LiveUse> {
    let mut live_uses = Vec::new();
    let syntax_uses = index
        .calls()
        .iter()
        .filter(|call| call.kind != CallKind::Function)
        .filter_map(|call| Some((call.scope, call.use_id?)))
        .collect::<HashSet<_>>();

    for scope in index.scope_ids() {
        let phase = phase_for_scope(index, scope);
        for (use_id, use_site) in index.uses(scope).iter() {
            if syntax_uses.contains(&(scope, use_id))
                || declarations.is_inert(text_offset(use_site.range().start()))
            {
                continue;
            }
            let symbol = index.symbols(scope).symbol(use_site.symbol());
            let name = symbol.name().to_owned();
            if is_dots_element(&name) || is_return_keyword(index, context, &name, scope, use_id) {
                continue;
            }
            let range = use_site.range();
            let start = text_offset(range.start());
            let end = text_offset(range.end());
            live_uses.push(LiveUse {
                name,
                start,
                end,
                scope,
                use_id,
                callee_kind: callee_kind(index, scope, use_id),
                phase,
            });
        }
    }
    live_uses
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
    source: &SourceId,
    context: &OakParseContext,
    root: &RRoot,
    index: &SemanticIndex,
    function_calls: &[FunctionCall],
    calls_by_use: &CallsByUse<'_>,
    live_uses: &[LiveUse],
) -> Vec<NameRef> {
    let data_masks = data_mask_ranges(context, index, function_calls);
    live_uses
        .iter()
        .filter_map(|live_use| {
            let call = calls_by_use.get(&(live_use.scope, live_use.use_id));
            let masked = data_masks.iter().any(|mask| mask.contains(&live_use.start));
            let kind = match live_use.callee_kind {
                CalleeKind::DefinitelyLexical
                    if call.is_some() && !reaches_only_closures(root, index, live_use) =>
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
            let replaced = call.is_some_and(|call| is_replacement_target(call));
            Some(NameRef {
                name: if replaced {
                    BindingName::from(format!("{}<-", live_use.name))
                } else {
                    BindingName::from(live_use.name.as_str())
                },
                kind,
                phase: live_use.phase,
                guards: Vec::new(),
                span: Span::new(*source, live_use.start, live_use.end),
            })
        })
        .collect()
}

fn lexical_calls(
    source: &SourceId,
    root: &RRoot,
    index: &SemanticIndex,
    scopes: &LexicalScopes,
    calls_by_use: &CallsByUse<'_>,
    live_uses: &[LiveUse],
) -> Vec<CallSite> {
    let mut live_calls = Vec::new();

    for live_use in live_uses {
        let Some(&raw) = calls_by_use.get(&(live_use.scope, live_use.use_id)) else {
            continue;
        };
        let Some((scope, arguments)) = call_arguments(source, root, index, live_uses, scopes, raw)
        else {
            continue;
        };
        live_calls.push(CallSite {
            callee: Atom::from(live_use.name.as_str()),
            callee_kind: live_use.callee_kind,
            qualification: None,
            arguments,
            scope,
            phase: live_use.phase,
            guards: Vec::new(),
            span: Span::new(*source, node_range(raw).start, node_range(raw).end),
        });
    }
    live_calls
}

type CallsByUse<'a> = HashMap<(ScopeId, UseId), &'a RCall>;

#[derive(Clone, Copy)]
struct Translation<'a> {
    source: &'a SourceId,
    root: &'a RRoot,
    index: &'a SemanticIndex,
    scopes: &'a LexicalScopes,
    declarations: &'a Declarations,
    function_calls: &'a [FunctionCall],
}

fn syntax_call_facts(
    translation: Translation<'_>,
    context: &OakParseContext,
    references: &mut Vec<NameRef>,
    live_calls: &mut Vec<CallSite>,
) {
    let Translation {
        source,
        root,
        index,
        scopes,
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
        let node = call.node.to_node(root.syntax());
        let span = ast_span(source, &node);
        if declarations.is_inert(span.start) {
            continue;
        }
        let (callee, callee_range) = syntax_callee(index, call.scope, use_id);
        let callee_kind = callee_kind(index, call.scope, use_id);
        let phase = phase_for_scope(index, call.scope);
        let reference = match callee_kind {
            CalleeKind::DefinitelyLexical => None,
            CalleeKind::ConditionalFallthrough => Some(NameRefKind::ConditionalFallthrough),
            CalleeKind::DefinitelyExternal => (callee.starts_with('%')
                || !context.resolves_to_base(callee))
            .then_some(NameRefKind::External),
        };
        if let Some(kind) = reference {
            references.push(NameRef {
                name: BindingName::from(callee),
                kind,
                phase,
                guards: Vec::new(),
                span: Span::new(*source, callee_range.start, callee_range.end),
            });
        }
        let arguments = match &node {
            AnyRExpression::RBinaryExpression(binary) => {
                let (Ok(left), Ok(right)) = (binary.left(), binary.right()) else {
                    continue;
                };
                [left, right]
                    .map(|operand| {
                        let value = static_arg_of(&operand);
                        CallArgument {
                            binding: scopes.argument_binding(index, call.scope, value.as_ref()),
                            value,
                            name: None,
                            span: Some(ast_span(source, &operand)),
                            is_local_closure: false,
                        }
                    })
                    .into()
            }
            _ => Box::default(),
        };
        live_calls.push(CallSite {
            callee: Atom::from(callee),
            callee_kind,
            qualification: None,
            arguments,
            scope: scopes.ids[&call.scope],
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
    source: &SourceId,
    context: &OakParseContext,
    root: &RRoot,
    index: &SemanticIndex,
    calls_by_use: &CallsByUse<'_>,
    live_uses: &[LiveUse],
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
            (!is_base).then(|| issue(name, ast_span(source, &call.node.to_node(root.syntax()))))
        });
    let returns = live_uses
        .iter()
        .filter(|live_use| live_use.name == "return")
        .filter_map(|live_use| calls_by_use.get(&(live_use.scope, live_use.use_id)))
        .map(|call| issue("return", ast_span(source, *call)));
    forms.chain(returns).collect()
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

fn ast_span(source: &SourceId, node: &impl AstNode<Language = air_r_syntax::RLanguage>) -> Span {
    let range = node.syntax().text_trimmed_range();
    Span::new(
        *source,
        text_offset(range.start()),
        text_offset(range.end()),
    )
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

fn deduplicate_calls(calls: &mut Vec<CallSite>) {
    calls.sort_by(|left, right| {
        (
            left.span.start,
            left.span.end,
            left.qualified_package(),
            left.callee.as_str(),
        )
            .cmp(&(
                right.span.start,
                right.span.end,
                right.qualified_package(),
                right.callee.as_str(),
            ))
    });
    calls.dedup_by(|left, right| {
        left.span.start == right.span.start
            && left.span.end == right.span.end
            && left.callee == right.callee
            && left.qualification == right.qualification
    });
}

fn collect_resources(
    source: SourceId,
    context: &OakParseContext,
    calls: &[CallSite],
) -> Vec<ResourceRef> {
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
            span: Span::new(source, call.span.start, call.span.end),
        });
    }
    resources
}

fn collect_superassignments(
    source: SourceId,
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
                phase: phase_for_scope(index, site),
                guards: Vec::new(),
                span: Span::new(source, span_start, span_end),
            });
        }
    }
    (effects, suppressed)
}

fn translate_diagnostics(source: SourceId, index: &SemanticIndex) -> Vec<SemanticIssue> {
    let span = |range: biome_rowan::TextRange| {
        Span::new(source, text_offset(range.start()), text_offset(range.end()))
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
    source: &SourceId,
    root: &RRoot,
    index: &SemanticIndex,
    live_uses: &[LiveUse],
    scopes: &LexicalScopes,
    call: &RCall,
) -> Option<(LexicalScopeId, Box<[CallArgument]>)> {
    let (scope, lexical) = scopes.at(index, node_range(call).start);
    let mut arguments = call
        .arguments()
        .ok()?
        .items()
        .iter()
        .map(|argument| {
            let argument = argument.ok()?;
            let value = argument.value();
            let static_value = value.as_ref().and_then(static_arg_of);
            let mut argument = CallArgument {
                binding: scopes.argument_binding(index, scope, static_value.as_ref()),
                value: static_value,
                name: argument
                    .name_clause()
                    .and_then(|clause| clause.name().ok())
                    .and_then(|name| census::argument_name(&name))
                    .map(Atom::from),
                span: value.as_ref().map(|value| ast_span(source, value)),
                is_local_closure: false,
            };
            argument.is_local_closure = local_closure_argument(root, index, live_uses, &argument);
            Some(argument)
        })
        .collect::<Option<Vec<_>>>()?;
    if arguments
        .last()
        .is_some_and(|argument| argument.name.is_none() && argument.span.is_none())
    {
        arguments.pop();
    }
    Some((lexical, arguments.into()))
}

fn local_closure_argument(
    root: &RRoot,
    index: &SemanticIndex,
    live_uses: &[LiveUse],
    argument: &CallArgument,
) -> bool {
    let Some(StaticArg::Symbol(name)) = &argument.value else {
        return false;
    };
    let Some(use_site) = live_uses.iter().find(|live_use| {
        live_use.name == *name
            && argument
                .span
                .as_ref()
                .is_some_and(|span| live_use.start == span.start && live_use.end == span.end)
            && live_use.callee_kind == CalleeKind::DefinitelyLexical
    }) else {
        return false;
    };
    index
        .reaching_definitions(use_site.scope, use_site.use_id)
        .any(|(scope, definition_id)| definition_is_closure(root, index, scope, definition_id))
}

fn reaches_only_closures(root: &RRoot, index: &SemanticIndex, live_use: &LiveUse) -> bool {
    let mut definitions = index
        .reaching_definitions(live_use.scope, live_use.use_id)
        .peekable();
    definitions.peek().is_some()
        && definitions
            .all(|(scope, definition_id)| definition_is_closure(root, index, scope, definition_id))
}

fn definition_is_closure(
    root: &RRoot,
    index: &SemanticIndex,
    scope: ScopeId,
    definition_id: oak_semantic::semantic_index::DefinitionId,
) -> bool {
    let definition = &index.definitions(scope)[definition_id];
    matches!(definition.kind(), DefinitionKind::Assignment(_))
        && assignment_of(root, definition.kind()).is_some_and(|assignment| {
            matches!(assignment.value, AnyRExpression::RFunctionDefinition(_))
        })
}

fn superassignment_parts(
    root: &RRoot,
    kind: &DefinitionKind,
    target_start: usize,
    target_end: usize,
) -> Option<SuperAssignmentParts> {
    let assignment = assignment_of(root, kind)?;
    let value = node_range(&assignment.value);
    let span = if assignment.value_first {
        TextRange::new(value.start, target_end)
    } else {
        TextRange::new(target_start, value.end)
    };
    let value_symbol = match static_arg_of(&assignment.value) {
        Some(StaticArg::Symbol(name)) => Some((name, value.start, value.end)),
        _ => None,
    };
    Some(SuperAssignmentParts { span, value_symbol })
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
