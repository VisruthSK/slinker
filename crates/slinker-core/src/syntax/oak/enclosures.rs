use super::census::{IndexedNodes, node_name, node_range, statement_expressions};
use super::context::OakParseContext;
use super::declarations::{Declarations, callable_name, sole_positional_argument};
use super::overwrites::LocalValues;
use super::{callee_kind, lexical_scope, outer_frame, outer_function, syntax_callee, text_offset};
use crate::package::Atom;
use crate::syntax::facts::{
    CallId, CallSite, CallableName, CalleeKind, Calls, FunctionSource, LexicalScopeId,
    ReturnedFrame, StaticArg, StaticEnvironment,
};
use crate::syntax::source::TextRange;
use air_r_syntax::{
    AnyRExpression, RBinaryExpression, RCall, RFunctionDefinition, RRoot, RSyntaxNode,
};
use biome_rowan::{AstNode, AstSeparatedList};
use oak_semantic::semantic_index::{
    Call, CallKind, DefinitionKind, ScopeId, ScopeKind, SemanticIndex,
};
use oak_semantic::value_origins::Origins;
use std::cell::OnceCell;
use std::collections::BTreeMap;

const KEEPS_FUNCTION: &[&str] = &["attr<-", "attributes<-", "class<-", "oldClass<-"];

pub(super) struct FunctionSources<'a> {
    pub(super) values: &'a LocalValues<'a>,
    context: &'a OakParseContext,
    index: &'a SemanticIndex,
    nodes: &'a IndexedNodes<'a>,
    expressions: &'a [AnyRExpression],
    replaced: OnceCell<Replaced>,
}

#[derive(Default)]
struct Replaced {
    origins: Origins,
    in_enclosing_scope: bool,
}

impl<'a> FunctionSources<'a> {
    pub(super) fn new(
        context: &'a OakParseContext,
        index: &'a SemanticIndex,
        nodes: &'a IndexedNodes<'a>,
        values: &'a LocalValues<'a>,
        expressions: &'a [AnyRExpression],
    ) -> Self {
        Self {
            values,
            context,
            index,
            nodes,
            expressions,
            replaced: OnceCell::new(),
        }
    }

    fn replaced(&self) -> &Replaced {
        self.replaced.get_or_init(|| {
            let mut replaced = Replaced {
                in_enclosing_scope: self.expressions.iter().any(replaces_in_enclosing_scope),
                ..Replaced::default()
            };
            let operations =
                self.index.calls().iter().filter(|call| {
                    call.kind == CallKind::Operation && self.may_replace_value(call)
                });
            for call in operations {
                if let Some(object @ AnyRExpression::RIdentifier(_)) =
                    replaced_object(self.nodes.of(call))
                {
                    let origins = self.values.of(&object);
                    replaced.origins.expressions.extend(origins.expressions);
                    replaced.origins.free_names.extend(origins.free_names);
                }
            }
            replaced
        })
    }

    fn may_replace_value(&self, call: &Call) -> bool {
        let Some(use_id) = call.use_id else {
            return true;
        };
        let (name, _) = syntax_callee(self.index, call.scope, use_id);
        let keeps_function = KEEPS_FUNCTION.contains(&name)
            && self.context.resolves_to_base(name)
            && callee_kind(self.index, call.scope, use_id) == CalleeKind::DefinitelyExternal;
        name.ends_with("<-") && !keeps_function
    }

    fn origins(&self, expression: &AnyRExpression) -> Option<Origins> {
        let origins = self.values.of(expression);
        if !origins.is_complete {
            return None;
        }
        let replaced = self.replaced();
        let unchanged = !replaced.in_enclosing_scope
            && !origins
                .expressions
                .iter()
                .any(|origin| replaced.origins.expressions.contains(origin))
            && !origins
                .free_names
                .iter()
                .any(|name| replaced.origins.free_names.contains(name));
        unchanged.then_some(origins)
    }

    pub(super) fn environment(
        &self,
        function: TextRange,
        calls: &Calls,
    ) -> Option<StaticEnvironment> {
        let function = self
            .expressions
            .iter()
            .find(|expression| node_range(*expression) == function)?;
        if matches!(function, AnyRExpression::RNullExpression(_)) {
            return None;
        }
        Some(
            self.sources(function, calls)
                .map_or(StaticEnvironment::Unproved, StaticEnvironment::Enclosure),
        )
    }

    fn sources(&self, function: &AnyRExpression, calls: &Calls) -> Option<Box<[FunctionSource]>> {
        let origins = self.origins(function)?;
        let written = origins.expressions.iter().map(|origin| match origin {
            AnyRExpression::RNamespaceExpression(_) => {
                callable_name(origin).map(FunctionSource::Named)
            }
            AnyRExpression::RCall(_) => calls
                .spanning(node_range(origin))
                .map(|call| FunctionSource::Returned(call.id())),
            AnyRExpression::RFunctionDefinition(function) => {
                is_assigned_at_top_level(function).then_some(FunctionSource::TopLevel)
            }
            _ => None,
        });
        let free = origins.free_names.iter().map(|name| {
            Some(FunctionSource::Named(CallableName {
                package: None,
                name: name.as_str().into(),
            }))
        });
        let sources = written.chain(free).collect::<Option<Vec<_>>>()?;
        (!sources.is_empty()).then(|| sources.into())
    }

    pub(super) fn is_outer_function(&self, scope: LexicalScopeId) -> bool {
        outer_frame(self.index).is_some_and(|frame| frame.scope == scope)
    }

    pub(super) fn is_function(&self, scope: LexicalScopeId) -> bool {
        self.function_scope(scope).is_some()
    }

    pub(super) fn enclosing_function(&self, scope: LexicalScopeId) -> Option<LexicalScopeId> {
        let parent = lexical_scope(self.index.scope(self.function_scope(scope)?).parent()?);
        self.is_function(parent).then_some(parent)
    }

    fn function_scope(&self, scope: LexicalScopeId) -> Option<ScopeId> {
        self.index.scope_ids().find(|candidate| {
            lexical_scope(*candidate) == scope
                && self.index.scope(*candidate).kind() == ScopeKind::Function
        })
    }

    pub(super) fn producing_call(&self, span: TextRange, calls: &Calls) -> Option<CallId> {
        let expression = self
            .expressions
            .iter()
            .find(|expression| node_range(*expression) == span)?;
        let origins = self.values.of(expression);
        let [producer] = origins.expressions.as_slice() else {
            return None;
        };
        if !origins.is_complete || !origins.free_names.is_empty() {
            return None;
        }
        calls.spanning(node_range(producer)).map(CallSite::id)
    }

    pub(super) fn returned_frame(
        &self,
        root: &RRoot,
        calls: &Calls,
        declarations: &Declarations,
    ) -> Option<ReturnedFrame> {
        let index = self.index;
        let function = statement_expressions(&root.statements())
            .find_map(|expression| outer_function(&expression))?;
        let frame = function_scope(index, &function)?;
        let body = function.body().ok()?;
        let returns_value = |origin: &AnyRExpression| {
            matches!(origin, AnyRExpression::RFunctionDefinition(_))
                || matches!(origin, AnyRExpression::RCall(call) if call_name(call).as_deref() == Some("return"))
        };
        if !self.values.of(&body).expressions.iter().any(returns_value) {
            return None;
        }
        let mut results = vec![body];
        for call in function.syntax().descendants().filter_map(RCall::cast) {
            if enclosing_function(call.syntax()).as_ref() != Some(&function) {
                continue;
            }
            match call_name(&call).as_deref() {
                Some("UseMethod") => return None,
                Some("return") => results.push(sole_positional_argument(&call)?),
                _ => {}
            }
        }
        for result in &results {
            let origins = self.origins(result)?;
            if !origins.free_names.is_empty() {
                return None;
            }
            for origin in &origins.expressions {
                let created_in_frame = match origin {
                    AnyRExpression::RFunctionDefinition(created) => {
                        let scope = function_scope(index, created)?;
                        index.scope(scope).parent() == Some(frame)
                    }
                    AnyRExpression::RCall(call) => call_name(call).as_deref() == Some("return"),
                    _ => false,
                };
                if !created_in_frame {
                    return None;
                }
            }
        }
        Some(ReturnedFrame {
            writable: writable_names(index, frame, calls, declarations),
        })
    }
}

pub(super) fn returned_calls(
    context: &OakParseContext,
    index: &SemanticIndex,
    root: &RRoot,
) -> Vec<TextRange> {
    let Some(function) = statement_expressions(&root.statements())
        .find_map(|expression| outer_function(&expression))
    else {
        return Vec::new();
    };
    if !context.resolves_to_base("return")
        || !index
            .uses_of("return")
            .iter()
            .all(|(scope, read, _)| index.reaching_definitions(*scope, *read).next().is_none())
    {
        return Vec::new();
    }
    function
        .syntax()
        .descendants()
        .filter_map(RCall::cast)
        .filter(|call| {
            call_name(call).as_deref() == Some("return")
                && enclosing_function(call.syntax()).as_ref() == Some(&function)
        })
        .filter_map(|call| match sole_positional_argument(&call)? {
            value @ AnyRExpression::RCall(_) => Some(node_range(&value)),
            _ => None,
        })
        .collect()
}

fn writable_names(
    index: &SemanticIndex,
    frame: ScopeId,
    calls: &Calls,
    declarations: &Declarations,
) -> Vec<Atom> {
    let passed_opaquely = |range: TextRange| {
        calls.iter().any(|call| {
            call.arguments.iter().any(|argument| {
                argument.span == Some(range)
                    && argument.functions.is_none()
                    && matches!(argument.value, Some(StaticArg::Symbol(_)))
            })
        })
    };
    let symbols = index.symbols(frame);
    let mut names = BTreeMap::new();
    for (_, definition) in index.definitions(frame).iter() {
        let name = symbols.symbol(definition.symbol()).name();
        let local = !matches!(definition.kind(), DefinitionKind::Parameter(_));
        *names.entry(name).or_insert(true) &= local;
    }
    names
        .into_iter()
        .filter(|(name, local)| {
            *local
                && !declarations
                    .declarations
                    .iter()
                    .any(|declaration| declaration.binding.name.as_str() == *name)
                && index.uses_of(name).into_iter().all(|(_, _, read)| {
                    let range = read.range();
                    passed_opaquely(TextRange::new(
                        text_offset(range.start()),
                        text_offset(range.end()),
                    ))
                })
        })
        .map(|(name, _)| Atom::from(name))
        .collect()
}

pub(super) fn call_name(call: &RCall) -> Option<String> {
    match call.function().ok()? {
        AnyRExpression::RNamespaceExpression(access) => node_name(&access.right().ok()?),
        function => node_name(&function),
    }
}

fn enclosing_function(node: &RSyntaxNode) -> Option<RFunctionDefinition> {
    node.ancestors().skip(1).find_map(RFunctionDefinition::cast)
}

fn is_assigned_at_top_level(function: &RFunctionDefinition) -> bool {
    function
        .syntax()
        .parent()
        .and_then(RBinaryExpression::cast)
        .and_then(|assignment| assignment.syntax().parent()?.parent()?.parent())
        .is_some_and(|root| RRoot::can_cast(root.kind()))
}

fn function_scope(index: &SemanticIndex, function: &RFunctionDefinition) -> Option<ScopeId> {
    let range = function.syntax().text_trimmed_range();
    index
        .scope_ids()
        .find(|scope| index.scope(*scope).range() == range)
}

pub(super) fn replaced_object(target: &AnyRExpression) -> Option<AnyRExpression> {
    match target {
        AnyRExpression::RSubset(subset) => subset.function().ok(),
        AnyRExpression::RSubset2(subset) => subset.function().ok(),
        AnyRExpression::RExtractExpression(extract) => extract.left().ok(),
        AnyRExpression::RCall(call) => call.arguments().ok()?.items().iter().next()?.ok()?.value(),
        _ => None,
    }
}

pub(super) fn replacement_target(expression: &AnyRExpression) -> Option<AnyRExpression> {
    let AnyRExpression::RBinaryExpression(assignment) = expression else {
        return None;
    };
    match assignment.operator().ok()?.text_trimmed() {
        "<-" | "=" | "<<-" => assignment.left().ok(),
        "->" | "->>" => assignment.right().ok(),
        _ => None,
    }
}

pub(super) fn replacement_value(expression: &AnyRExpression) -> Option<AnyRExpression> {
    let AnyRExpression::RBinaryExpression(assignment) = expression else {
        return None;
    };
    match assignment.operator().ok()?.text_trimmed() {
        "<-" | "=" | "<<-" => assignment.right().ok(),
        "->" | "->>" => assignment.left().ok(),
        _ => None,
    }
}

pub(super) fn modified_name(expression: &AnyRExpression) -> Option<String> {
    let mut object = replaced_object(&replacement_target(expression)?)?;
    while let Some(inner) = replaced_object(&object) {
        object = inner;
    }
    node_name(&object)
}

fn replaces_in_enclosing_scope(expression: &AnyRExpression) -> bool {
    let AnyRExpression::RBinaryExpression(assignment) = expression else {
        return false;
    };
    enclosing_target(assignment).is_some_and(|target| {
        !matches!(
            target,
            AnyRExpression::RIdentifier(_) | AnyRExpression::AnyRValue(_)
        )
    })
}

fn enclosing_target(assignment: &RBinaryExpression) -> Option<AnyRExpression> {
    match assignment.operator().ok()?.text_trimmed() {
        "<<-" => assignment.left().ok(),
        "->>" => assignment.right().ok(),
        _ => None,
    }
}
