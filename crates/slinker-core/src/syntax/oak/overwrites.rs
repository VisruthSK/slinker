use super::census::{FunctionCall, argument_name, node_name, static_arg_of};
use super::context::{FrameAccess, OakParseContext};
use super::declarations::Declarations;
use super::enclosures::{replaced_object, replacement_target};
use super::environments::names_with_values;
use super::removal::{callee_name, is_current_environment, scopes_naming_a_function};
use super::{callee_kind, is_function_local};
use crate::syntax::facts::{CalleeKind, StaticArg};
use air_r_syntax::{AnyRExpression, RCall, RExtractExpression, RIdentifier, RSubset2};
use biome_rowan::{AstNode, AstSeparatedList};
use oak_semantic::arguments::{MatchScope, match_arguments};
use oak_semantic::semantic_index::{ScopeId, SemanticIndex, UseId};
use oak_semantic::value_origins::{Origins, ValueOrigins};
use std::collections::BTreeSet;

pub(super) struct LocalValues<'a> {
    index: &'a SemanticIndex,
    origins: ValueOrigins<'a>,
    overwrites: Vec<Overwrite>,
    frame: FrameAccess,
}

struct Overwrite {
    scope: ScopeId,
    name: Option<String>,
}

impl<'a> LocalValues<'a> {
    pub(super) fn collect(
        origins: ValueOrigins<'a>,
        calls: &[FunctionCall],
        context: &OakParseContext,
        index: &'a SemanticIndex,
        expressions: &[AnyRExpression],
        declarations: &Declarations,
    ) -> Self {
        let frames = expressions
            .iter()
            .flat_map(names_with_values)
            .filter(|(_, value)| is_current_environment(value))
            .map(|(name, _)| name)
            .collect::<BTreeSet<_>>();
        let is_own_frame = |value: &AnyRExpression| {
            is_current_environment(value)
                || node_name(value).is_some_and(|name| frames.contains(&name))
        };
        let called = calls.iter().filter_map(|call| {
            let name = callee_name(call, index)?;
            let is_base = context.resolves_to_base(&name)
                && call.use_id.is_none_or(|use_id| {
                    callee_kind(index, call.scope, use_id) != CalleeKind::DefinitelyLexical
                });
            (is_base && is_writer(&name) && writes_into(&name, &call.node, is_own_frame)).then(
                || Overwrite {
                    scope: call.scope,
                    name: written_name(&name, &call.node),
                },
            )
        });
        let replaced = expressions.iter().filter_map(|expression| {
            let target = replacement_target(expression)?;
            is_own_frame(&replaced_object(&target)?).then(|| Overwrite {
                scope: index
                    .scope_at(expression.syntax().text_trimmed_range().start())
                    .0,
                name: member_name(&target),
            })
        });
        let indirect =
            scopes_naming_a_function(is_writer, calls, context, index, expressions, declarations)
                .into_iter()
                .map(|scope| Overwrite { scope, name: None });
        let overwrites = called.chain(replaced).chain(indirect).collect();
        Self {
            index,
            origins,
            overwrites,
            frame: context.frame_access(),
        }
    }

    pub(super) fn of(&self, expression: &AnyRExpression) -> Origins {
        let mut origins = self.origins.of(expression);
        let is_overwritten = self.has_overwrites()
            && expression
                .syntax()
                .descendants()
                .filter_map(RIdentifier::cast)
                .filter_map(|name| {
                    self.index
                        .use_at(name.syntax().text_trimmed_range().start())
                })
                .any(|(scope, use_id, _)| self.may_be_overwritten(scope, use_id));
        if is_overwritten {
            origins.is_complete = false;
        }
        origins
    }

    pub(super) fn of_use(&self, scope: ScopeId, use_id: UseId) -> Origins {
        let mut origins = self.origins.of_use(scope, use_id);
        if self.may_be_overwritten(scope, use_id) {
            origins.is_complete = false;
        }
        origins
    }

    fn has_overwrites(&self) -> bool {
        self.frame == FrameAccess::UnknownCode || !self.overwrites.is_empty()
    }

    fn may_be_overwritten(&self, scope: ScopeId, use_id: UseId) -> bool {
        if !self.has_overwrites() {
            return false;
        }
        let symbol = self.index.uses(scope)[use_id].symbol();
        let name = self.index.symbols(scope).symbol(symbol).name();
        let Some((owner, ..)) = self.index.resolve(name, scope) else {
            return false;
        };
        if self.frame == FrameAccess::UnknownCode && is_function_local(self.index, name, scope) {
            return true;
        }
        self.overwrites.iter().any(|overwrite| {
            overwrite
                .name
                .as_deref()
                .is_none_or(|written| written == name)
                && self
                    .index
                    .ancestor_scope_ids(overwrite.scope)
                    .any(|scope| scope == owner)
        })
    }
}

fn is_writer(name: &str) -> bool {
    matches!(
        name,
        "assign" | "delayedAssign" | "list2env" | "load" | "makeActiveBinding"
    )
}

fn formals(writer: &str) -> &'static [&'static str] {
    match writer {
        "assign" => &["x", "value", "pos", "envir", "inherits", "immediate"],
        "delayedAssign" => &["x", "value", "eval.env", "assign.env"],
        "list2env" => &["x", "envir", "parent"],
        "load" => &["file", "envir", "verbose"],
        "makeActiveBinding" => &["sym", "fun", "env"],
        _ => &[],
    }
}

fn writes_into(writer: &str, call: &RCall, is_own_frame: impl Fn(&AnyRExpression) -> bool) -> bool {
    let environment = ["envir", "pos", "assign.env", "env"]
        .into_iter()
        .find_map(|formal| argument(writer, call, formal));
    match environment {
        Some(value) => is_own_frame(&value),
        None => matches!(writer, "assign" | "delayedAssign" | "load"),
    }
}

fn written_name(writer: &str, call: &RCall) -> Option<String> {
    let formal = match writer {
        "assign" | "delayedAssign" => "x",
        "makeActiveBinding" => "sym",
        _ => return None,
    };
    literal(&argument(writer, call, formal)?)
}

pub(super) fn member_name(target: &AnyRExpression) -> Option<String> {
    if let Some(extract) = RExtractExpression::cast_ref(target.syntax()) {
        let member = extract.right().ok()?;
        return Some(member.syntax().text_trimmed().to_string().replace('`', ""));
    }
    let subset = RSubset2::cast_ref(target.syntax())?;
    let member = subset.arguments().ok()?.items().iter().next()?.ok()?;
    literal(&member.value()?)
}

fn literal(value: &AnyRExpression) -> Option<String> {
    match static_arg_of(value)? {
        StaticArg::String(name) => Some(name.as_str().to_owned()),
        _ => None,
    }
}

fn argument(writer: &str, call: &RCall, wanted: &str) -> Option<AnyRExpression> {
    let formals = formals(writer);
    let arguments = named_arguments(call);
    let matched = match_arguments(
        arguments.iter().map(|(name, _)| name.as_deref()),
        formals,
        MatchScope::Signature,
    )
    .ok()?;
    let formal = formals.iter().position(|formal| *formal == wanted)?;
    Some(arguments.get(matched.argument(formal)?)?.1.clone())
}

fn named_arguments(call: &RCall) -> Vec<(Option<String>, AnyRExpression)> {
    call.arguments()
        .into_iter()
        .flat_map(|arguments| {
            arguments
                .items()
                .iter()
                .filter_map(|argument| {
                    let argument = argument.ok()?;
                    let name = argument
                        .name_clause()
                        .and_then(|clause| argument_name(&clause.name().ok()?));
                    Some((name, argument.value()?))
                })
                .collect::<Vec<_>>()
        })
        .collect()
}
