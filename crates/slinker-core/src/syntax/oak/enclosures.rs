use super::census::{IndexedNodes, argument_name, node_name, node_range, statement_expressions};
use super::context::OakParseContext;
use super::declarations::{Declarations, callable_name, sole_positional_argument};
use super::environments::names_with_values;
use super::overwrites::{LocalValues, member_name};
use super::proofs::is_base_call;
use super::{
    ast_span, callee_kind, lexical_scope, outer_frame, outer_function, syntax_callee, text_offset,
};
use crate::package::Atom;
use crate::syntax::facts::{
    CallId, CallSite, CallableName, CalleeKind, Calls, FunctionSource, LexicalScopeId,
    ReturnedFrame, ReturnedFunctions, StaticArg, StaticEnvironment,
};
use crate::syntax::source::TextRange;
use air_r_syntax::{
    AnyRExpression, AnyRValue, RBinaryExpression, RCall, RFunctionDefinition, RRoot, RSyntaxNode,
};
use biome_rowan::{AstNode, AstSeparatedList};
use oak_semantic::semantic_index::{
    Call, CallKind, DefinitionKind, ScopeId, ScopeKind, SemanticIndex,
};
use oak_semantic::value_origins::Origins;
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};

const KEEPS_FUNCTION: &[&str] = &["attr<-", "attributes<-", "class<-", "oldClass<-"];

const RETURNS_PLAIN_DATA: &[&str] = &[
    ".Call",
    "character",
    "complex",
    "double",
    "integer",
    "length",
    "logical",
    "ncol",
    "nrow",
    "numeric",
    "raw",
    "rep",
    "rep_len",
    "seq",
    "seq.int",
    "seq_along",
    "seq_len",
    "vector",
];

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
    enclosing_names: BTreeSet<String>,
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
                enclosing_names: self
                    .expressions
                    .iter()
                    .filter(|expression| replaces_in_enclosing_scope(expression))
                    .filter_map(modified_name)
                    .collect(),
                ..Replaced::default()
            };
            let operations =
                self.index.calls().iter().filter(|call| {
                    call.kind == CallKind::Operation && self.may_replace_value(call)
                });
            let assigned = self
                .expressions
                .iter()
                .flat_map(names_with_values)
                .filter(|(name, _)| replaced.enclosing_names.contains(name))
                .map(|(_, value)| self.values.of(&value))
                .collect::<Vec<_>>();
            for origins in assigned {
                replaced.origins.expressions.extend(origins.expressions);
                replaced.origins.free_names.extend(origins.free_names);
            }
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
        let unchanged = !origins
            .expressions
            .iter()
            .any(|origin| replaced.origins.expressions.contains(origin))
            && !origins.free_names.iter().any(|name| {
                replaced.origins.free_names.contains(name)
                    || replaced.enclosing_names.contains(name)
            });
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
        let written = origins.expressions.iter().flat_map(|origin| match origin {
            AnyRExpression::RNamespaceExpression(_) => {
                vec![callable_name(origin).map(FunctionSource::Named)]
            }
            AnyRExpression::RCall(_) => vec![
                calls
                    .spanning(node_range(origin))
                    .map(|call| FunctionSource::Returned(call.id())),
            ],
            AnyRExpression::RFunctionDefinition(function) => {
                vec![is_assigned_at_top_level(function).then_some(FunctionSource::TopLevel)]
            }
            AnyRExpression::RExtractExpression(_) | AnyRExpression::RSubset2(_) => {
                self.member_sources(origin, calls)
            }
            _ => vec![None],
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

    fn member_sources(
        &self,
        member: &AnyRExpression,
        calls: &Calls,
    ) -> Vec<Option<FunctionSource>> {
        let producers = || {
            let name = member_name(member)?;
            let origins = self.origins(&replaced_object(member)?)?;
            if !origins.free_names.is_empty() || origins.expressions.is_empty() {
                return None;
            }
            origins
                .expressions
                .iter()
                .map(|origin| match origin {
                    AnyRExpression::RCall(call) if self.calls_the_outer_function(call) => {
                        Some(FunctionSource::OwnMember(Atom::from(name.as_str())))
                    }
                    AnyRExpression::RCall(_) => calls
                        .spanning(node_range(origin))
                        .map(|call| FunctionSource::Member(call.id(), Atom::from(name.as_str()))),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()
        };
        producers().map_or_else(|| vec![None], |found| found.into_iter().map(Some).collect())
    }

    fn calls_the_outer_function(&self, call: &RCall) -> bool {
        let origins = call
            .function()
            .ok()
            .and_then(|callee| self.origins(&callee));
        origins.is_some_and(|origins| {
            origins.free_names.is_empty()
                && matches!(
                    origins.expressions.as_slice(),
                    [AnyRExpression::RFunctionDefinition(function)]
                        if is_assigned_at_top_level(function)
                )
        })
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
                || matches!(origin, AnyRExpression::RCall(call) if matches!(call_name(call).as_deref(), Some("return" | "list")))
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
        let mut returned: Option<ReturnedFunctions> = None;
        for result in &results {
            let origins = self.origins(result)?;
            if !origins.free_names.is_empty() {
                return None;
            }
            for origin in &origins.expressions {
                let functions = match origin {
                    AnyRExpression::RFunctionDefinition(created) => self
                        .is_created_in(frame, created)
                        .then_some(ReturnedFunctions::Closure)?,
                    AnyRExpression::RCall(call) => match call_name(call).as_deref() {
                        Some("return") => continue,
                        Some("list") => self.listed_functions(frame, call, calls)?,
                        _ => return None,
                    },
                    _ => return None,
                };
                returned = Some(match (returned, functions) {
                    (None, functions) => functions,
                    (Some(ReturnedFunctions::Closure), ReturnedFunctions::Closure) => {
                        ReturnedFunctions::Closure
                    }
                    (
                        Some(ReturnedFunctions::Members(known)),
                        ReturnedFunctions::Members(other),
                    ) => ReturnedFunctions::Members(known.intersection(&other).cloned().collect()),
                    _ => return None,
                });
            }
        }
        Some(ReturnedFrame {
            functions: returned?,
            writable: self.writable_names(frame, calls, declarations),
        })
    }

    fn is_created_in(&self, frame: ScopeId, function: &RFunctionDefinition) -> bool {
        function_scope(self.index, function)
            .is_some_and(|scope| self.index.scope(scope).parent() == Some(frame))
    }

    fn listed_functions(
        &self,
        frame: ScopeId,
        list: &RCall,
        calls: &Calls,
    ) -> Option<ReturnedFunctions> {
        let site = calls.spanning(ast_span(list))?;
        if !is_base_call(self.context, site) {
            return None;
        }
        let mut names = BTreeSet::new();
        let mut members = BTreeSet::new();
        for argument in list.arguments().ok()?.items().iter() {
            let argument = argument.ok()?;
            let name = argument
                .name_clause()
                .and_then(|clause| argument_name(&clause.name().ok()?));
            let Some(name) = name else {
                if matches!(argument.value(), Some(AnyRExpression::RDots(_))) {
                    return None;
                }
                continue;
            };
            if !names.insert(name.clone()) {
                members.remove(&Atom::from(name.as_str()));
                continue;
            }
            let is_created = argument
                .value()
                .and_then(|value| self.origins(&value))
                .is_some_and(|origins| {
                    origins.free_names.is_empty()
                        && !origins.expressions.is_empty()
                        && origins.expressions.iter().all(|origin| {
                            matches!(origin, AnyRExpression::RFunctionDefinition(function)
                                if self.is_created_in(frame, function))
                        })
                });
            if is_created {
                members.insert(Atom::from(name.as_str()));
            }
        }
        Some(ReturnedFunctions::Members(members))
    }

    fn writable_names(
        &self,
        frame: ScopeId,
        calls: &Calls,
        declarations: &Declarations,
    ) -> Vec<Atom> {
        let holds_plain_data = self.names_holding_plain_data(calls);
        let mut names = writable_names(self.index, frame, calls, declarations);
        names.extend(
            locals(self.index, frame, declarations)
                .into_iter()
                .filter(|name| holds_plain_data(name))
                .map(Atom::from),
        );
        names.sort_unstable();
        names.dedup();
        names
    }

    fn names_holding_plain_data<'b>(&'b self, calls: &'b Calls) -> impl Fn(&str) -> bool + 'b {
        let mut held = BTreeMap::<String, Vec<AnyRExpression>>::new();
        for (name, value) in self.expressions.iter().flat_map(names_with_values) {
            held.entry(name).or_default().push(value);
        }
        let loop_names = self
            .expressions
            .iter()
            .filter_map(|expression| match expression {
                AnyRExpression::RForStatement(statement) => node_name(&statement.variable().ok()?),
                _ => None,
            })
            .collect::<BTreeSet<_>>();
        let function_arguments = calls
            .iter()
            .flat_map(|call| &call.arguments)
            .filter(|argument| argument.functions.is_some())
            .collect::<Vec<_>>();
        let argument_spans = function_arguments
            .iter()
            .filter_map(|argument| argument.span)
            .collect::<Vec<_>>();
        let mut run_names = function_arguments
            .iter()
            .filter_map(|argument| match &argument.value {
                Some(StaticArg::Symbol(name) | StaticArg::String(name)) => Some(name.to_string()),
                _ => None,
            })
            .collect::<BTreeSet<_>>();
        let mut run_values = Vec::new();
        for expression in self.expressions {
            let run = match expression {
                AnyRExpression::RCall(call) => call.function().ok(),
                argument if argument_spans.contains(&node_range(argument)) => {
                    Some(argument.clone())
                }
                _ => None,
            };
            if let Some(run) = run {
                run_names.extend(node_name(&run));
                run_values.extend(self.values.of(&run).expressions);
            }
        }
        move |name| {
            !run_names.contains(name)
                && !loop_names.contains(name)
                && held.get(name).is_some_and(|values| {
                    values.iter().all(|value| {
                        self.is_plain_data(name, value, calls)
                            && !self
                                .values
                                .of(value)
                                .expressions
                                .iter()
                                .any(|origin| run_values.contains(origin))
                    })
                })
        }
    }

    fn is_plain_data(&self, name: &str, value: &AnyRExpression, calls: &Calls) -> bool {
        match value {
            AnyRExpression::RNullExpression(_) | AnyRExpression::RNaExpression(_) => true,
            AnyRExpression::AnyRValue(value) => !matches!(value, AnyRValue::RStringValue(_)),
            AnyRExpression::RBinaryExpression(operation) => {
                operation.operator().is_ok_and(|operator| {
                    matches!(operator.text_trimmed(), "+" | "-" | "*" | "/" | "^")
                })
            }
            AnyRExpression::RSubset(subset) => subset
                .function()
                .ok()
                .and_then(|object| node_name(&object))
                .is_some_and(|object| object == name),
            AnyRExpression::RIdentifier(_) => {
                let origins = self.values.of(value);
                origins.is_complete
                    && origins.free_names.is_empty()
                    && !origins.expressions.is_empty()
                    && origins.expressions.iter().all(|origin| {
                        !matches!(origin, AnyRExpression::RIdentifier(_))
                            && self.is_plain_data(name, origin, calls)
                    })
            }
            AnyRExpression::RCall(call) => calls.spanning(ast_span(call)).is_some_and(|call| {
                is_base_call(self.context, call)
                    && RETURNS_PLAIN_DATA.contains(&call.callee.as_str())
            }),
            _ => false,
        }
    }
}

fn locals<'a>(
    index: &'a SemanticIndex,
    frame: ScopeId,
    declarations: &Declarations,
) -> Vec<&'a str> {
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
        })
        .map(|(name, _)| name)
        .collect()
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
    locals(index, frame, declarations)
        .into_iter()
        .filter(|name| {
            index.uses_of(name).into_iter().all(|(_, _, read)| {
                let range = read.range();
                passed_opaquely(TextRange::new(
                    text_offset(range.start()),
                    text_offset(range.end()),
                ))
            })
        })
        .map(Atom::from)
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
