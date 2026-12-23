use super::census::{FunctionCall, argument_name, static_arg_of};
use super::context::OakParseContext;
use super::declarations::{declaration_call, literal_strings};
use super::{LiveUse, ast_span, callee_kind, syntax_callee, text_offset};
use crate::syntax::facts::{CalleeKind, SemanticIssue, SemanticIssueKind, StaticArg};
use crate::syntax::source::TextRange;
use air_r_syntax::{AnyRExpression, RCall};
use biome_rowan::{AstNode, AstSeparatedList};
use oak_semantic::semantic_index::{ScopeId, SemanticIndex};

pub(super) struct Removals {
    literal: Vec<Removal>,
    pub(super) issues: Vec<SemanticIssue>,
}

struct Removal {
    scope: ScopeId,
    names: Vec<String>,
    span: TextRange,
    outer_loop: Option<TextRange>,
}

impl Removals {
    pub(super) fn collect(
        calls: &[FunctionCall],
        context: &OakParseContext,
        index: &SemanticIndex,
    ) -> Self {
        let mut removals = Self {
            literal: Vec::new(),
            issues: Vec::new(),
        };
        for call in calls {
            if !is_base_removal(call, context, index) {
                continue;
            }
            let span = ast_span(&call.node);
            match removed_names(&call.node) {
                RemovedNames::ElsewhereOnly => {}
                RemovedNames::Literal(names) => removals.literal.push(Removal {
                    scope: call.scope,
                    names,
                    span,
                    outer_loop: outer_loop(&call.node),
                }),
                RemovedNames::Computed => removals.issues.push(SemanticIssue {
                    kind: SemanticIssueKind::UnsupportedControl,
                    message: "rm() removes local names computed at run time, so later names have no established binding".into(),
                    span: Some(span),
                }),
            }
        }
        removals
    }

    pub(super) fn may_unbind(&self, index: &SemanticIndex, live_use: &LiveUse<'_>) -> bool {
        self.literal.iter().any(|removal| {
            removal.names.iter().any(|name| name == live_use.name)
                && index
                    .resolve(live_use.name, live_use.scope)
                    .is_some_and(|(owner, ..)| owner == removal.scope)
                && removal.precedes(index, live_use)
        })
    }
}

impl Removal {
    fn precedes(&self, index: &SemanticIndex, live_use: &LiveUse<'_>) -> bool {
        if live_use.start >= self.span.start && live_use.end <= self.span.end {
            return false;
        }
        if live_use.scope != self.scope
            || self
                .outer_loop
                .is_some_and(|range| range.start <= live_use.start && live_use.end <= range.end)
        {
            return true;
        }
        live_use.start >= self.span.end
            && index
                .reaching_definitions(live_use.scope, live_use.use_id)
                .any(|(scope, definition)| {
                    let range = index.definitions(scope)[definition].range();
                    text_offset(range.start()) < self.span.end
                })
    }
}

enum RemovedNames {
    Literal(Vec<String>),
    Computed,
    ElsewhereOnly,
}

fn removed_names(call: &RCall) -> RemovedNames {
    let Ok(arguments) = call.arguments() else {
        return RemovedNames::Computed;
    };
    let mut names = Some(Vec::new());
    for argument in arguments.items().iter() {
        let Ok(argument) = argument else {
            return RemovedNames::Computed;
        };
        let name = argument
            .name_clause()
            .and_then(|clause| clause.name().ok())
            .and_then(|name| argument_name(&name));
        let Some(value) = argument.value() else {
            continue;
        };
        let removed = match name.as_deref() {
            Some("envir") if is_current_environment(&value) => continue,
            Some("envir" | "pos") => return RemovedNames::ElsewhereOnly,
            Some("inherits") => continue,
            Some("list") => listed_names(&value),
            _ => match static_arg_of(&value) {
                Some(StaticArg::Symbol(name)) if name.as_str() == "..." => None,
                Some(StaticArg::Symbol(name) | StaticArg::String(name)) => {
                    Some(vec![name.as_str().to_owned()])
                }
                _ => None,
            },
        };
        names = names.zip(removed).map(|(mut names, removed)| {
            names.extend(removed);
            names
        });
    }
    names.map_or(RemovedNames::Computed, RemovedNames::Literal)
}

fn listed_names(value: &AnyRExpression) -> Option<Vec<String>> {
    match declaration_call(value) {
        Some((callee, arguments)) if callee == "c" => literal_strings(&arguments),
        Some(_) => None,
        None => literal_strings(std::slice::from_ref(value)),
    }
}

fn is_current_environment(value: &AnyRExpression) -> bool {
    declaration_call(value)
        .is_some_and(|(callee, arguments)| callee == "environment" && arguments.is_empty())
}

fn is_base_removal(call: &FunctionCall, context: &OakParseContext, index: &SemanticIndex) -> bool {
    match call.use_id {
        Some(use_id) => {
            let (name, _) = syntax_callee(index, call.scope, use_id);
            matches!(name, "rm" | "remove")
                && context.resolves_to_base(name)
                && callee_kind(index, call.scope, use_id) != CalleeKind::DefinitelyLexical
        }
        None => call.node.function().is_ok_and(|function| {
            matches!(
                function.syntax().text_trimmed().to_string().as_str(),
                "base::rm" | "base::remove"
            )
        }),
    }
}

fn outer_loop(call: &RCall) -> Option<TextRange> {
    call.syntax()
        .ancestors()
        .skip(1)
        .filter_map(AnyRExpression::cast)
        .take_while(|ancestor| !matches!(ancestor, AnyRExpression::RFunctionDefinition(_)))
        .filter(|ancestor| {
            matches!(
                ancestor,
                AnyRExpression::RForStatement(_)
                    | AnyRExpression::RWhileStatement(_)
                    | AnyRExpression::RRepeatStatement(_)
            )
        })
        .last()
        .map(|ancestor| ast_span(&ancestor))
}

pub(super) fn rebound_dispatch_state(
    index: &SemanticIndex,
    calls: &[FunctionCall],
) -> Vec<SemanticIssue> {
    let continues_dispatch = calls.iter().any(|call| {
        call.use_id
            .is_some_and(|use_id| syntax_callee(index, call.scope, use_id).0 == "NextMethod")
    });
    if !continues_dispatch {
        return Vec::new();
    }
    index
        .scope_ids()
        .flat_map(|scope| {
            index
                .definitions(scope)
                .iter()
                .filter_map(move |(_, definition)| {
                    let name = index.symbols(scope).symbol(definition.symbol()).name();
                    let range = definition.range();
                    matches!(name, ".Class" | ".Generic").then(|| SemanticIssue {
                        kind: SemanticIssueKind::UnsupportedControl,
                        message: format!(
                            "assigning `{name}` changes which method NextMethod() dispatches to"
                        ),
                        span: Some(TextRange::new(
                            text_offset(range.start()),
                            text_offset(range.end()),
                        )),
                    })
                })
        })
        .collect()
}
