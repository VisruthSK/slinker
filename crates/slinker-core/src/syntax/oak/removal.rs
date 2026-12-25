use super::census::{FunctionCall, argument_name, static_arg_of};
use super::context::OakParseContext;
use super::declarations::{Declarations, callable_name, declaration_call, literal_strings};
use super::enclosures::modified_name;
use super::{
    LiveUse, ast_span, callee_kind, fetches_functions_by_name, syntax_callee, text_offset,
};
use crate::syntax::facts::{CalleeKind, SemanticIssue, SemanticIssueKind, StaticArg};
use crate::syntax::source::TextRange;
use air_r_syntax::{AnyRExpression, AnyRValue, RCall};
use biome_rowan::{AstNode, AstSeparatedList};
use oak_semantic::semantic_index::{ScopeId, SemanticIndex};

pub(super) struct Removals {
    literal: Vec<Removal>,
    indirect: Vec<ScopeId>,
    pub(super) issues: Vec<SemanticIssue>,
}

struct Removal {
    scope: ScopeId,
    names: Vec<String>,
    frame: RemovalFrame,
    span: TextRange,
    outer_loop: Option<TextRange>,
}

impl Removals {
    pub(super) fn collect(
        calls: &[FunctionCall],
        context: &OakParseContext,
        index: &SemanticIndex,
        expressions: &[AnyRExpression],
        declarations: &Declarations,
    ) -> Self {
        let mut removals = Self {
            literal: Vec::new(),
            indirect: scopes_naming_a_function(
                is_removal,
                calls,
                context,
                index,
                expressions,
                declarations,
            ),
            issues: Vec::new(),
        };
        let captures_a_frame = calls.iter().any(|call| {
            callee_name(call, index).is_some_and(|name| {
                matches!(
                    name.as_str(),
                    "environment" | "sys.frame" | "sys.frames" | "as.environment" | "pos.to.env"
                )
            })
        });
        for call in calls {
            if !is_base_removal(call, context, index) {
                continue;
            }
            let span = ast_span(&call.node);
            let frame = removal_frame(&call.node);
            if frame == RemovalFrame::Elsewhere
                || (frame == RemovalFrame::Unknown && !captures_a_frame)
            {
                continue;
            }
            match removed_names(&call.node) {
                RemovedNames::Literal(names) => removals.literal.push(Removal {
                    scope: call.scope,
                    names,
                    frame,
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
        let Some((owner, ..)) = index.resolve(live_use.name, live_use.scope) else {
            return false;
        };
        self.indirect
            .iter()
            .any(|scope| index.ancestor_scope_ids(*scope).any(|scope| scope == owner))
            || self.literal.iter().any(|removal| {
                removal.names.iter().any(|name| name == live_use.name)
                    && removal.reaches(index, live_use.name, owner)
                    && (owner != removal.scope || removal.precedes(index, live_use))
            })
    }
}

impl Removal {
    fn reaches(&self, index: &SemanticIndex, name: &str, owner: ScopeId) -> bool {
        match self.frame {
            RemovalFrame::Current => index
                .resolve(name, self.scope)
                .is_some_and(|(found, ..)| found == owner),
            RemovalFrame::Enclosing | RemovalFrame::Unknown => index
                .ancestor_scope_ids(self.scope)
                .any(|scope| scope == owner),
            RemovalFrame::Elsewhere => false,
        }
    }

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
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RemovalFrame {
    Current,
    Enclosing,
    Elsewhere,
    Unknown,
}

fn removal_frame(call: &RCall) -> RemovalFrame {
    let Ok(arguments) = call.arguments() else {
        return RemovalFrame::Unknown;
    };
    let named = |wanted: &str| {
        arguments
            .items()
            .iter()
            .filter_map(std::result::Result::ok)
            .find(|argument| {
                argument
                    .name_clause()
                    .and_then(|clause| clause.name().ok())
                    .and_then(|name| argument_name(&name))
                    .as_deref()
                    == Some(wanted)
            })
            .and_then(|argument| argument.value())
    };
    let frame = named("envir")
        .or_else(|| named("pos"))
        .map_or(RemovalFrame::Current, |value| environment_frame(&value));
    let inherits = named("inherits")
        .is_some_and(|value| !matches!(static_arg_of(&value), Some(StaticArg::Logical(false))));
    if inherits && frame == RemovalFrame::Current {
        RemovalFrame::Enclosing
    } else {
        frame
    }
}

fn environment_frame(value: &AnyRExpression) -> RemovalFrame {
    if is_current_environment(value) || value.syntax().text_trimmed() == "-1" {
        return RemovalFrame::Current;
    }
    if let AnyRExpression::AnyRValue(value) = value {
        return match value {
            AnyRValue::RDoubleValue(_) | AnyRValue::RIntegerValue(_) => RemovalFrame::Elsewhere,
            _ => RemovalFrame::Unknown,
        };
    }
    match value {
        AnyRExpression::RCall(call) => {
            match call.function().ok().as_ref().and_then(callable_name) {
                Some(callable)
                    if matches!(
                        callable.name.as_str(),
                        "parent.frame" | "globalenv" | "baseenv" | "topenv" | "asNamespace"
                    ) =>
                {
                    RemovalFrame::Elsewhere
                }
                _ => RemovalFrame::Unknown,
            }
        }
        AnyRExpression::RIdentifier(name) if name.syntax().text_trimmed() == ".GlobalEnv" => {
            RemovalFrame::Elsewhere
        }
        _ => RemovalFrame::Unknown,
    }
}

fn is_removal(name: &str) -> bool {
    matches!(name, "rm" | "remove")
}

pub(super) fn scopes_naming_a_function(
    is_wanted: fn(&str) -> bool,
    calls: &[FunctionCall],
    context: &OakParseContext,
    index: &SemanticIndex,
    expressions: &[AnyRExpression],
    declarations: &Declarations,
) -> Vec<ScopeId> {
    let called = calls
        .iter()
        .filter_map(|call| Some((call.scope, call.use_id?)))
        .collect::<Vec<_>>();
    let passed = index.scope_ids().flat_map(|scope| {
        let called = &called;
        index
            .uses(scope)
            .iter()
            .filter(move |(use_id, use_site)| {
                let name = index.symbols(scope).symbol(use_site.symbol()).name();
                is_wanted(name)
                    && context.resolves_to_base(name)
                    && callee_kind(index, scope, *use_id) != CalleeKind::DefinitelyLexical
                    && !called.contains(&(scope, *use_id))
                    && !declarations.is_inert(text_offset(use_site.range().start()))
            })
            .map(move |_| scope)
    });
    let qualified = expressions.iter().filter_map(|expression| {
        let AnyRExpression::RNamespaceExpression(access) = expression else {
            return None;
        };
        let is_callee = access.syntax().parent().and_then(RCall::cast).is_some();
        let callable = callable_name(expression)?;
        (!is_callee && is_wanted(callable.name.as_str())).then(|| {
            index
                .scope_at(access.syntax().text_trimmed_range().start())
                .0
        })
    });
    let fetched = calls.iter().filter_map(|call| {
        let arguments = call.node.arguments().ok()?;
        let names_the_function = arguments
            .items()
            .iter()
            .filter_map(|argument| static_arg_of(&argument.ok()?.value()?))
            .any(|value| matches!(value, StaticArg::String(name) if is_wanted(&name)));
        (names_the_function && fetches_functions_by_name(&callee_name(call, index)?))
            .then_some(call.scope)
    });
    passed.chain(qualified).chain(fetched).collect()
}

pub(super) fn callee_name(call: &FunctionCall, index: &SemanticIndex) -> Option<String> {
    match call.use_id {
        Some(use_id) => Some(syntax_callee(index, call.scope, use_id).0.to_owned()),
        None => callable_name(&call.node.function().ok()?)
            .map(|callable| callable.name.as_str().to_owned()),
    }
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
            Some("envir" | "pos" | "inherits") => continue,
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

pub(super) fn is_current_environment(value: &AnyRExpression) -> bool {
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
    expressions: &[AnyRExpression],
    calls: &[FunctionCall],
) -> Vec<SemanticIssue> {
    let continues_dispatch = calls
        .iter()
        .any(|call| callee_name(call, index).as_deref() == Some("NextMethod"));
    if !continues_dispatch {
        return Vec::new();
    }
    let assigned = index.scope_ids().flat_map(|scope| {
        index.definitions(scope).iter().map(move |(_, definition)| {
            let name = index.symbols(scope).symbol(definition.symbol()).name();
            let range = definition.range();
            (
                name.to_owned(),
                TextRange::new(text_offset(range.start()), text_offset(range.end())),
            )
        })
    });
    let modified = expressions
        .iter()
        .filter_map(|expression| Some((modified_name(expression)?, ast_span(expression))));
    assigned
        .chain(modified)
        .filter(|(name, _)| matches!(name.as_str(), ".Class" | ".Generic"))
        .map(|(name, span)| SemanticIssue {
            kind: SemanticIssueKind::UnsupportedControl,
            message: format!("assigning `{name}` changes which method NextMethod() dispatches to"),
            span: Some(span),
        })
        .collect()
}
