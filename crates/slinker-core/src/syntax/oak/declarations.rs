use super::census::{FunctionCall, argument_name, identifier_name, node_name, static_arg_of};
use super::context::OakParseContext;
use super::{ast_span, callee_kind, callee_name, lexical_binding, lexical_scope, text_offset};
use crate::package::{BindingName, PackageName};
use crate::syntax::facts::{
    BindingDeclaration, CallableName, CalleeKind, DeclaredDomain, IdempotentFunction,
    LexicalBindingId, LexicalScopeId, SemanticIssue, SemanticIssueKind, StaticArg,
};
use crate::syntax::source::TextRange;
use air_r_syntax::{AnyRExpression, RCall};
use biome_rowan::{AstNode, AstSeparatedList};
use oak_semantic::semantic_index::{ScopeId, SemanticIndex};
use std::collections::BTreeSet;

pub(super) struct Declarations {
    pub(super) declarations: Vec<BindingDeclaration>,
    pub(super) idempotent: Vec<IdempotentFunction>,
    pub(super) inert: Vec<std::ops::Range<usize>>,
    pub(super) issues: Vec<SemanticIssue>,
}

impl Declarations {
    pub(super) fn is_inert(&self, offset: usize) -> bool {
        self.inert.iter().any(|range| range.contains(&offset))
    }
}

pub(super) fn collect_declarations(
    calls: &[FunctionCall],
    context: &OakParseContext,
    index: &SemanticIndex,
) -> Declarations {
    let mut collected = Declarations {
        declarations: Vec::new(),
        idempotent: Vec::new(),
        inert: Vec::new(),
        issues: Vec::new(),
    };
    for function_call in calls {
        let call = &function_call.node;
        let scope = function_call.scope;
        let lexical = lexical_scope(scope);
        let Ok(function) = call.function() else {
            continue;
        };
        let is_declare = match (function_call.use_id, &function) {
            (Some(use_id), _) => {
                callee_name(index, function_call) == Some("declare")
                    && context.resolves_to_base("declare")
                    && callee_kind(index, scope, use_id) == CalleeKind::DefinitelyExternal
            }
            (None, AnyRExpression::RNamespaceExpression(namespace)) => {
                namespace
                    .left()
                    .ok()
                    .and_then(|name| node_name(&name))
                    .as_deref()
                    == Some("base")
                    && namespace
                        .right()
                        .ok()
                        .and_then(|name| node_name(&name))
                        .as_deref()
                        == Some("declare")
            }
            _ => false,
        };
        let Ok(arguments) = call.arguments() else {
            continue;
        };
        if !is_declare {
            continue;
        }
        for argument in arguments.items().iter().filter_map(std::result::Result::ok) {
            let Some(value) = argument.value() else {
                continue;
            };
            let range = value.syntax().text_trimmed_range();
            collected
                .inert
                .push(text_offset(range.start())..text_offset(range.end()));
            let AnyRExpression::RCall(language) = value else {
                continue;
            };
            if identifier_callee(&language).is_none_or(|callee| callee.as_str() != "slinker") {
                continue;
            }
            collect_slinker_declaration(index, (scope, lexical), &language, &mut collected);
        }
    }
    collected
}

pub(super) fn collect_slinker_declaration(
    index: &SemanticIndex,
    (scope, lexical): (ScopeId, LexicalScopeId),
    language: &RCall,
    collected: &mut Declarations,
) {
    let Ok(arguments) = language.arguments() else {
        return;
    };
    for argument in arguments.items().iter().filter_map(std::result::Result::ok) {
        let span = ast_span(&argument);
        let name = argument
            .name_clause()
            .and_then(|clause| clause.name().ok())
            .and_then(|name| argument_name(&name));
        let value = argument.value();
        if let Some(name) = &name
            && value.as_ref().is_some_and(is_idempotent)
            && lexical_binding(index, name, scope)
                .is_none_or(|binding| is_whole_file(index, binding.defining_scope))
        {
            collected.idempotent.push(IdempotentFunction {
                name: name.as_str().into(),
                span,
            });
            continue;
        }
        let domain = value
            .and_then(|value| declared_domain(&value, |name| lexical_binding(index, name, scope)));
        let issue = match (name, domain) {
            (Some(name), Some(domain)) => match lexical_binding(index, &name, scope) {
                Some(binding)
                    if collected.declarations.iter().any(|declaration| {
                        declaration.binding == binding
                            && std::mem::discriminant(&declaration.domain)
                                != std::mem::discriminant(&domain)
                    }) =>
                {
                    format!("declarations for `{name}` mix different kinds of declaration")
                }
                Some(binding) => {
                    collected.declarations.push(BindingDeclaration {
                        declaring_scope: lexical,
                        binding,
                        domain,
                        span,
                    });
                    continue;
                }
                None => format!("declared name `{name}` is not a lexical binding in this function"),
            },
            (None, _) => "slinker() declarations must name the binding they constrain".to_owned(),
            (Some(name), None) => format!(
                "declaration for `{name}` must be s3(\"class\", ...), one_of(s3(...), ...), strings(\"value\", ...) with literal strings, callables(pkg::f, g, ...), one_of(names(x)), evaluated_in(x) or evaluated_as_glue_in(x) with a variable of this function, used_only_in_error_messages(), or idempotent() for a function of the package"
            ),
        };
        collected.issues.push(SemanticIssue {
            kind: SemanticIssueKind::InvalidDeclaration,
            message: issue,
            span: Some(span),
        });
    }
}

fn is_whole_file(index: &SemanticIndex, scope: LexicalScopeId) -> bool {
    index.scope_ids().next().map(lexical_scope) == Some(scope)
}

fn is_idempotent(value: &AnyRExpression) -> bool {
    declaration_call(value)
        .is_some_and(|(callee, arguments)| callee == "idempotent" && arguments.is_empty())
}

pub(super) fn declared_domain(
    value: &AnyRExpression,
    binding_of: impl Fn(&str) -> Option<LexicalBindingId>,
) -> Option<DeclaredDomain> {
    let (callee, arguments) = declaration_call(value)?;
    if callee == "one_of"
        && let Some(object) = object_with_the_names(&arguments)
    {
        return binding_of(&object).map(DeclaredDomain::MemberNames);
    }
    match callee.as_str() {
        "used_only_in_error_messages" if arguments.is_empty() => {
            Some(DeclaredDomain::ErrorMessagesOnly)
        }
        "evaluated_in" => sole_variable(&arguments)
            .and_then(|environment| binding_of(&environment))
            .map(DeclaredDomain::EvaluatedIn),
        "evaluated_as_glue_in" => sole_variable(&arguments)
            .and_then(|environment| binding_of(&environment))
            .map(DeclaredDomain::EvaluatedAsGlueIn),
        "strings" => literal_strings(&arguments)
            .map(|strings| DeclaredDomain::Strings(strings.into_iter().collect())),
        "s3" | "one_of" => declared_classes(value).map(DeclaredDomain::Classes),
        "callables" if !arguments.is_empty() => arguments
            .iter()
            .map(callable_name)
            .collect::<Option<BTreeSet<_>>>()
            .map(DeclaredDomain::Callables),
        _ => None,
    }
}

fn object_with_the_names(alternatives: &[AnyRExpression]) -> Option<String> {
    let [names] = alternatives else {
        return None;
    };
    let (callee, arguments) = declaration_call(names)?;
    (callee == "names")
        .then(|| sole_variable(&arguments))
        .flatten()
}

fn sole_variable(arguments: &[AnyRExpression]) -> Option<String> {
    match arguments {
        [variable @ AnyRExpression::RIdentifier(_)] => node_name(variable),
        _ => None,
    }
}

pub(super) fn error_message_code(
    index: &SemanticIndex,
    declarations: &[BindingDeclaration],
) -> Vec<TextRange> {
    declarations
        .iter()
        .filter(|declaration| declaration.domain == DeclaredDomain::ErrorMessagesOnly)
        .filter_map(|declaration| {
            let scope = index
                .scope_ids()
                .find(|scope| lexical_scope(*scope) == declaration.declaring_scope)?;
            let range = index.scope(scope).range();
            Some(TextRange::new(
                text_offset(range.start()),
                text_offset(range.end()),
            ))
        })
        .collect()
}

pub(super) fn callable_name(value: &AnyRExpression) -> Option<CallableName> {
    let (package, name) = match value {
        AnyRExpression::RNamespaceExpression(namespace) => (
            Some(node_name(&namespace.left().ok()?)?),
            node_name(&namespace.right().ok()?)?,
        ),
        AnyRExpression::RIdentifier(identifier) => (None, node_name(identifier)?),
        _ => return None,
    };
    Some(CallableName {
        package: package.map(PackageName::from),
        name: BindingName::from(name),
    })
}

pub(super) fn declared_classes(value: &AnyRExpression) -> Option<Vec<Vec<String>>> {
    let (callee, arguments) = declaration_call(value)?;
    match callee.as_str() {
        "s3" => literal_strings(&arguments).map(|classes| vec![classes]),
        "one_of" if !arguments.is_empty() => arguments
            .iter()
            .map(declared_classes)
            .collect::<Option<Vec<_>>>()
            .map(|alternatives| alternatives.into_iter().flatten().collect()),
        _ => None,
    }
}

pub(super) fn declaration_call(value: &AnyRExpression) -> Option<(String, Vec<AnyRExpression>)> {
    let AnyRExpression::RCall(call) = value else {
        return None;
    };
    let callee = identifier_callee(call)?;
    let arguments = call
        .arguments()
        .ok()?
        .items()
        .iter()
        .map(|argument| {
            let argument = argument.ok()?;
            argument.name_clause().is_none().then_some(())?;
            argument.value()
        })
        .collect::<Option<Vec<_>>>()?;
    Some((callee, arguments))
}

pub(super) fn literal_strings(arguments: &[AnyRExpression]) -> Option<Vec<String>> {
    if arguments.is_empty() {
        return None;
    }
    arguments
        .iter()
        .map(|argument| match static_arg_of(argument) {
            Some(StaticArg::String(value)) => Some(value.as_str().to_owned()),
            Some(StaticArg::Symbol(_) | StaticArg::Logical(_)) | None => None,
        })
        .collect()
}

pub(super) fn sole_positional_argument(call: &RCall) -> Option<AnyRExpression> {
    let arguments = call.arguments().ok()?.items();
    let mut items = arguments.iter();
    let argument = items.next()?.ok()?;
    if items.next().is_some() || argument.name_clause().is_some() {
        return None;
    }
    argument.value()
}

fn identifier_callee(call: &RCall) -> Option<String> {
    let AnyRExpression::RIdentifier(identifier) = call.function().ok()? else {
        return None;
    };
    identifier_name(&identifier)
}
