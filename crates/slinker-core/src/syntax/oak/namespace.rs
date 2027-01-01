use super::enclosures::FunctionSources;
use super::{
    Declarations, IfRegion, OakParseContext, Translation, ast_span, call_arguments, is_base_call,
    lexical_scope, node_name, node_range, phase_for_scope, sole_positional_argument, static_arg_of,
    text_offset,
};
use crate::package::Atom;
use crate::syntax::facts::{
    ActiveBindingDef, CallArgument, CallSite, CalleeKind, Calls, FunctionSource, LexicalScopeId,
    MemberCall, NamespaceInfoRead, NamespaceInfoReceiver, NamespaceUse, NamespaceUseKind,
    PackageRef, SemanticIssue, SemanticIssueKind, StaticArg, StaticEnvironment,
};
use crate::syntax::source::TextRange;
use air_r_syntax::{AnyRExpression, RBinaryExpression, RNamespaceExpression, RSyntaxKind};
use biome_rowan::{AstNode, AstSeparatedList};
use oak_semantic::semantic_index::{CallKind, NamespaceAccessKind, SemanticIndex};
use rustc_hash::FxHashMap;

const NAMESPACE_INFO: &str = ".__NAMESPACE__.";

pub(super) fn collect_namespace_info_reads(
    expressions: &[AnyRExpression],
    declarations: &Declarations,
) -> Vec<NamespaceInfoRead> {
    let mut reads = Vec::new();
    for expression in expressions {
        if declarations.is_inert(node_range(expression).start) {
            continue;
        }
        if let Some((receiver, member)) = member_access(expression)
            && member == NAMESPACE_INFO
        {
            reads.push(NamespaceInfoRead {
                receiver: namespace_info_receiver(&receiver),
                field: extracted_field(expression),
                span: ast_span(expression),
            });
        } else if let AnyRExpression::RIdentifier(_) = &expression
            && node_name(expression).as_deref() == Some(NAMESPACE_INFO)
            && let Some(field) = extracted_field(expression)
        {
            reads.push(NamespaceInfoRead {
                receiver: NamespaceInfoReceiver::Lexical,
                field: Some(field),
                span: ast_span(expression),
            });
        }
    }
    reads
}

pub(super) fn collect_member_calls(
    expressions: &[AnyRExpression],
    calls: &Calls,
    index: &SemanticIndex,
) -> Vec<MemberCall> {
    let defines_method_of = |operator: &str| {
        index.scope_ids().any(|scope| {
            index.definitions(scope).iter().any(|(_, definition)| {
                index
                    .symbols(scope)
                    .symbol(definition.symbol())
                    .name()
                    .strip_prefix(operator)
                    .is_some_and(|rest| rest.starts_with('.'))
            })
        })
    };
    expressions
        .iter()
        .filter_map(|access| {
            let (receiver, member) = member_access(access)?;
            let AnyRExpression::RIdentifier(_) = receiver else {
                return None;
            };
            let AnyRExpression::RCall(call) = AnyRExpression::cast(access.syntax().parent()?)?
            else {
                return None;
            };
            if call.function().ok()?.syntax() != access.syntax() {
                return None;
            }
            let span = node_range(access);
            let accessor = calls
                .starting_at(span.start)
                .find(|call| call.span == span && matches!(call.callee.as_str(), "$" | "[["))?;
            Some(MemberCall {
                receiver: node_range(&receiver),
                member: member.into(),
                accessor: accessor.id(),
                defines_accessor_method: defines_method_of(&accessor.callee),
            })
        })
        .collect()
}

fn member_access(expression: &AnyRExpression) -> Option<(AnyRExpression, String)> {
    match expression {
        AnyRExpression::RExtractExpression(extract)
            if extract.operator().ok()?.text_trimmed() == "$" =>
        {
            Some((extract.left().ok()?, node_name(&extract.right().ok()?)?))
        }
        AnyRExpression::RSubset2(subset) => {
            let mut arguments = subset.arguments().ok()?.items().iter();
            let index = arguments.next()?.ok()?.value()?;
            if arguments.next().is_some() {
                return None;
            }
            match static_arg_of(&index)? {
                StaticArg::String(member) => {
                    Some((subset.function().ok()?, member.as_str().to_owned()))
                }
                StaticArg::Symbol(_) | StaticArg::Logical(_) => None,
            }
        }
        _ => None,
    }
}

fn extracted_field(expression: &AnyRExpression) -> Option<String> {
    let parent = AnyRExpression::cast(expression.syntax().parent()?)?;
    let (receiver, member) = member_access(&parent)?;
    (receiver.syntax() == expression.syntax()).then_some(member)
}

fn namespace_info_receiver(receiver: &AnyRExpression) -> NamespaceInfoReceiver {
    let AnyRExpression::RCall(call) = receiver else {
        return NamespaceInfoReceiver::Computed;
    };
    let named = call.function().ok().is_some_and(|function| {
        let callee = match function {
            AnyRExpression::RNamespaceExpression(namespace)
                if namespace
                    .left()
                    .ok()
                    .and_then(|name| node_name(&name))
                    .as_deref()
                    == Some("base") =>
            {
                namespace.right().ok().and_then(|name| node_name(&name))
            }
            function => node_name(&function),
        };
        matches!(callee.as_deref(), Some("asNamespace" | "getNamespace"))
    });
    match sole_positional_argument(call).and_then(|argument| static_arg_of(&argument)) {
        Some(StaticArg::String(package)) if named => {
            NamespaceInfoReceiver::Namespace(package.into())
        }
        _ => NamespaceInfoReceiver::Computed,
    }
}

pub(super) fn shadowed_namespace_operators(
    context: &OakParseContext,
    index: &SemanticIndex,
    declarations: &Declarations,
) -> Vec<SemanticIssue> {
    let is_shadowed = |operator: &str| {
        !context.resolves_to_base(operator)
            || index.scope_ids().any(|scope| {
                index.definitions(scope).iter().any(|(_, definition)| {
                    index.symbols(scope).symbol(definition.symbol()).name() == operator
                })
            })
    };
    index
        .namespace_accesses()
        .iter()
        .filter_map(|access| {
            let start = text_offset(access.offset());
            let operator = match access.kind() {
                NamespaceAccessKind::Internal => ":::",
                NamespaceAccessKind::Export => "::",
            };
            (!declarations.is_inert(start) && is_shadowed(operator)).then(|| SemanticIssue {
                kind: SemanticIssueKind::UnsupportedControl,
                message: format!("shadowed `{operator}` has no established namespace lookup"),
                span: Some(TextRange::new(start, start)),
            })
        })
        .collect()
}

fn calls_receiving(access: &RNamespaceExpression) -> Vec<TextRange> {
    let start = node_range(access).start;
    access
        .syntax()
        .ancestors()
        .filter_map(AnyRExpression::cast)
        .filter(|ancestor| match ancestor {
            AnyRExpression::RCall(call) => call
                .arguments()
                .is_ok_and(|arguments| node_range(&arguments).start <= start),
            AnyRExpression::RBinaryExpression(binary) => binary
                .operator()
                .is_ok_and(|operator| !is_syntax_only(operator.kind())),
            AnyRExpression::RUnaryExpression(unary) => unary
                .operator()
                .is_ok_and(|operator| !is_syntax_only(operator.kind())),
            AnyRExpression::RSubset(_)
            | AnyRExpression::RSubset2(_)
            | AnyRExpression::RExtractExpression(_) => true,
            _ => false,
        })
        .map(|ancestor| node_range(&ancestor))
        .collect()
}

fn is_syntax_only(operator: RSyntaxKind) -> bool {
    matches!(
        operator,
        RSyntaxKind::ASSIGN
            | RSyntaxKind::ASSIGN_RIGHT
            | RSyntaxKind::SUPER_ASSIGN
            | RSyntaxKind::SUPER_ASSIGN_RIGHT
            | RSyntaxKind::EQUAL
            | RSyntaxKind::AND2
            | RSyntaxKind::OR2
            | RSyntaxKind::TILDE
    )
}

fn is_in_formula(access: &RNamespaceExpression) -> bool {
    access
        .syntax()
        .ancestors()
        .filter_map(AnyRExpression::cast)
        .any(|ancestor| {
            let operator = match &ancestor {
                AnyRExpression::RBinaryExpression(binary) => binary.operator(),
                AnyRExpression::RUnaryExpression(unary) => unary.operator(),
                _ => return false,
            };
            operator.is_ok_and(|operator| operator.kind() == RSyntaxKind::TILDE)
        })
}

pub(super) fn namespace_access_facts(
    translation: Translation<'_>,
    live_calls: &mut Vec<CallSite>,
) -> Vec<PackageRef> {
    let Translation {
        index,
        declarations,
        root,
        nodes,
        values,
    } = translation;
    let calls = index
        .calls()
        .iter()
        .filter(|call| call.use_id.is_none())
        .filter_map(|call| {
            let AnyRExpression::RCall(node) = nodes.of(call) else {
                return None;
            };
            let callee = node_range(&node.function().ok()?);
            Some((
                (callee.start, callee.end, call.kind == CallKind::Operation),
                (call.scope, node),
            ))
        })
        .collect::<FxHashMap<_, _>>();
    let mut package_refs = Vec::new();
    for access in index.namespace_accesses() {
        let start = text_offset(access.offset());
        if declarations.is_inert(start) {
            continue;
        }
        let namespace = root
            .syntax()
            .token_at_offset(access.offset())
            .right_biased()
            .and_then(|token| token.ancestors().find_map(RNamespaceExpression::cast))
            .expect("Oak namespace access belongs to the indexed Air tree");
        let access_end = node_range(&namespace).end;
        let internal = matches!(access.kind(), NamespaceAccessKind::Internal);
        let (package, symbol) = (access.package(), access.symbol());
        let written = namespace.right().ok().and_then(|node| node_name(&node));
        let is_replacement = written.as_deref() != Some(symbol);
        package_refs.push(PackageRef {
            package: package.into(),
            symbol: symbol.into(),
            internal,
            guards: Vec::new(),
            argument_of: calls_receiving(&namespace),
            is_in_formula: is_in_formula(&namespace),
            span: TextRange::new(start, access_end),
        });

        if let Some(&(scope, raw)) = calls.get(&(start, access_end, is_replacement)) {
            let Some(arguments) = call_arguments(values, index, scope, raw) else {
                continue;
            };
            live_calls.push(CallSite {
                callee: Atom::from(symbol),
                callee_kind: CalleeKind::DefinitelyExternal,
                callee_functions: None,
                qualification: Some(if internal {
                    crate::syntax::QualifiedCall::Internal(Atom::from(package))
                } else {
                    crate::syntax::QualifiedCall::Exported(Atom::from(package))
                }),
                arguments,
                scope: lexical_scope(scope),
                phase: phase_for_scope(index, scope),
                guards: Vec::new(),
                span: TextRange::new(node_range(raw).start, node_range(raw).end),
            });
        }
    }
    package_refs
}

pub(super) fn collect_active_bindings(
    context: &OakParseContext,
    calls: &Calls,
    sources: &FunctionSources<'_>,
    expressions: &[AnyRExpression],
    if_regions: &[IfRegion],
) -> Vec<ActiveBindingDef> {
    let mut bindings = Vec::new();

    for call in calls {
        if call.callee != "makeActiveBinding" || !is_base_call(context, call) {
            continue;
        }
        let Some(StaticArg::String(name)) = call
            .arguments
            .first()
            .and_then(|argument| argument.value.as_ref())
        else {
            continue;
        };
        let Some(target_argument) = call.arguments.get(2) else {
            continue;
        };
        let target = environment_target(context, calls, sources, expressions, target_argument);
        let Some(target) = target else {
            continue;
        };
        let certain = !if_regions.iter().any(|region| {
            region.then_branch.contains_range(call.span)
                || region
                    .else_branch
                    .is_some_and(|branch| branch.contains_range(call.span))
        });
        bindings.push(ActiveBindingDef {
            name: name.clone(),
            target,
            certain,
            guards: call.guards.clone(),
            span: TextRange::new(call.span.start, call.span.end),
        });
    }
    bindings
}

fn environment_target(
    context: &OakParseContext,
    calls: &Calls,
    sources: &FunctionSources<'_>,
    expressions: &[AnyRExpression],
    argument: &CallArgument,
) -> Option<StaticEnvironment> {
    let range = argument.span?;
    let expression = expressions
        .iter()
        .find(|expression| node_range(*expression) == range)?;
    let origins = sources.values.of(expression);
    let [producer] = origins.expressions.as_slice() else {
        return None;
    };
    if !origins.is_complete || !origins.free_names.is_empty() {
        return None;
    }
    let call = calls.spanning(node_range(producer))?;
    (is_base_call(context, call) && !matches!(call.callee.as_str(), "topenv" | "parent.env"))
        .then(|| static_environment(call, sources, calls))
        .flatten()
        .filter(|target| *target != StaticEnvironment::Unproved)
}

fn formal_argument<'a>(
    call: &'a CallSite,
    formals: &[&str],
    target: &str,
) -> Option<&'a CallArgument> {
    let target = formals.iter().position(|formal| *formal == target)?;
    let matched = oak_semantic::arguments::match_arguments(
        call.arguments
            .iter()
            .map(|argument| argument.name.as_deref()),
        formals,
        oak_semantic::arguments::MatchScope::Projection,
    )
    .ok()?;
    call.arguments.get(matched.argument(target)?)
}

pub(super) fn collect_namespace_uses(
    expressions: &[AnyRExpression],
    sources: &FunctionSources<'_>,
    calls: &Calls,
    declarations: &Declarations,
) -> Vec<NamespaceUse> {
    let mut uses = Vec::new();
    let producers = calls
        .iter()
        .filter_map(|call| {
            Some((
                call.span,
                (static_environment(call, sources, calls)?, call.id()),
            ))
        })
        .collect::<FxHashMap<_, _>>();
    if producers.is_empty() {
        return uses;
    }
    let produced_by = |expression: &AnyRExpression| producers.get(&node_range(expression)).cloned();
    for expression in expressions {
        let span = ast_span(expression);
        if declarations.is_inert(span.start) {
            continue;
        }
        let producers = match expression {
            AnyRExpression::RIdentifier(_) => sources
                .values
                .of(expression)
                .expressions
                .iter()
                .filter_map(produced_by)
                .collect::<Vec<_>>(),
            AnyRExpression::RCall(_) => produced_by(expression).into_iter().collect(),
            _ => Vec::new(),
        };
        for (target, producer) in producers {
            let mut operation = NamespaceUseKind::Escape;
            if let Some(parent) = expression.syntax().parent().and_then(AnyRExpression::cast) {
                if let Some((receiver, member)) = member_access(&parent) {
                    if receiver.syntax() == expression.syntax() {
                        let written = parent
                            .syntax()
                            .ancestors()
                            .filter_map(RBinaryExpression::cast)
                            .any(|assignment| {
                                assignment.operator().ok().is_some_and(|operator| {
                                    matches!(operator.text_trimmed(), "<-" | "=" | "<<-")
                                }) && assignment.left().ok().is_some_and(|left| {
                                    node_range(&left).contains_range(node_range(&parent))
                                })
                            });
                        operation = if written {
                            NamespaceUseKind::Write(member.into())
                        } else if member == NAMESPACE_INFO {
                            NamespaceUseKind::Metadata
                        } else {
                            let span = ast_span(&parent);
                            match calls.iter().find(|call| {
                                call.span == span && matches!(call.callee.as_str(), "$" | "[[")
                            }) {
                                Some(call) => NamespaceUseKind::Read {
                                    binding: member.into(),
                                    accessor: call.id(),
                                },
                                None => NamespaceUseKind::Escape,
                            }
                        };
                    }
                } else if let AnyRExpression::RBinaryExpression(assignment) = &parent
                    && assignment.operator().ok().is_some_and(|operator| {
                        matches!(operator.text_trimmed(), "<-" | "=" | "->")
                    })
                {
                    // Alias references receive their own obligations. The value may not otherwise escape.
                    if assignment
                        .right()
                        .ok()
                        .is_some_and(|right| right.syntax() == expression.syntax())
                        && matches!(assignment.left().ok(), Some(AnyRExpression::RIdentifier(_)))
                    {
                        operation = NamespaceUseKind::Alias;
                    }
                }
            }
            if operation == NamespaceUseKind::Escape
                && let Some((call, argument)) = calls.iter().find_map(|call| {
                    call.arguments
                        .iter()
                        .enumerate()
                        .find(|(_, argument)| argument.span.as_ref() == Some(&span))
                        .map(|(position, _)| (call, position))
                })
            {
                let peer = 1usize
                    .checked_sub(argument)
                    .and_then(|other| call.arguments.get(other)?.span)
                    .and_then(|span| sources.producing_call(span, calls));
                operation = NamespaceUseKind::Argument {
                    call: call.id(),
                    index: argument,
                    peer,
                };
            }
            uses.push(NamespaceUse {
                target,
                producer,
                operation,
                span,
            });
        }
    }
    uses
}

enum EnclosingCall {
    Frame(LexicalScopeId),
    CallerFrame,
}

fn enclosing_call(
    argument: &CallArgument,
    sources: &FunctionSources<'_>,
    calls: &Calls,
) -> Option<EnclosingCall> {
    let producer = sources.producing_call(argument.span?, calls)?;
    let call = calls.iter().find(|call| call.id() == producer)?;
    match call.callee.as_str() {
        "environment" if call.arguments.is_empty() && sources.is_function(call.scope) => {
            Some(EnclosingCall::Frame(call.scope))
        }
        "parent.env" => match enclosing_call(call.arguments.first()?, sources, calls)? {
            EnclosingCall::Frame(scope) => {
                sources.enclosing_function(scope).map(EnclosingCall::Frame)
            }
            EnclosingCall::CallerFrame => None,
        },
        "parent.frame" => Some(EnclosingCall::CallerFrame),
        _ => None,
    }
}

fn static_environment(
    call: &CallSite,
    sources: &FunctionSources<'_>,
    calls: &Calls,
) -> Option<StaticEnvironment> {
    match call.callee.as_str() {
        "asNamespace" | "getNamespace" | "loadNamespace" => {
            let formals: &[&str] = match call.callee.as_str() {
                "asNamespace" => &["ns", "base.OK"],
                "getNamespace" => &["name"],
                _ => &[
                    "package",
                    "lib.loc",
                    "keep.source",
                    "partial",
                    "versionCheck",
                    "keep.parse.data",
                ],
            };
            match formal_argument(call, formals, formals[0])?.value.as_ref() {
                Some(StaticArg::String(package)) => {
                    Some(StaticEnvironment::Namespace(package.as_str().into()))
                }
                _ => Some(StaticEnvironment::Unproved),
            }
        }
        "environment" => sources.environment(formal_argument(call, &["fun"], "fun")?.span?, calls),
        "topenv" => Some(match call.arguments.first() {
            None => StaticEnvironment::TopLevel,
            Some(argument) => match enclosing_call(argument, sources, calls) {
                Some(EnclosingCall::Frame(scope)) if sources.is_outer_function(scope) => {
                    StaticEnvironment::TopLevel
                }
                _ => StaticEnvironment::Unproved,
            },
        }),
        "parent.env" => match enclosing_call(call.arguments.first()?, sources, calls)? {
            EnclosingCall::Frame(scope) if !sources.is_outer_function(scope) => None,
            EnclosingCall::Frame(_) => Some(StaticEnvironment::Enclosure(
                [FunctionSource::TopLevel].into(),
            )),
            EnclosingCall::CallerFrame => Some(StaticEnvironment::Unproved),
        },
        "baseenv" | "baseNamespaceEnv" => Some(StaticEnvironment::Namespace("base".into())),
        _ => None,
    }
}
