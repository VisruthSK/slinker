use super::census::{argument_name, node_name, static_arg_of};
use super::declarations::{callable_name, literal_strings};
use super::enclosures::{
    call_name, modified_name, replaced_object, replacement_target, replacement_value,
};
use super::environments::names_with_values;
use super::overwrites::{LocalValues, member_name};
use super::{ast_span, lexical_binding, lexical_scope, text_offset};
use crate::syntax::facts::{
    BindingDeclaration, DeclaredDomain, LexicalBindingId, SemanticIssue, SemanticIssueKind,
    StaticArg,
};
use crate::syntax::source::TextRange;
use air_r_syntax::AnyRExpression;
use biome_rowan::{AstNode, AstSeparatedList};
use oak_semantic::semantic_index::SemanticIndex;

pub(super) fn contradicted_declarations(
    index: &SemanticIndex,
    expressions: &[AnyRExpression],
    values: &LocalValues<'_>,
    declarations: &[BindingDeclaration],
) -> Vec<SemanticIssue> {
    let program = Program {
        index,
        expressions,
        values,
    };
    let mut issues = Vec::new();
    for declaration in declarations {
        let name = &declaration.binding.name;
        match &declaration.domain {
            DeclaredDomain::Classes(classes) => {
                issues.extend(program.changes_after(
                    declaration,
                    &declaration.binding,
                    |change| keeps_the_class(change, classes),
                    &format!(
                        "`{name}` changes after declare() gives its class, so the declaration may no longer hold"
                    ),
                ));
            }
            DeclaredDomain::MemberNames(object) => {
                let message = format!(
                    "`{name}` or `{}` changes after declare() says that `{name}` names a function in `{}`, so the declaration may no longer hold",
                    object.name, object.name
                );
                for binding in [&declaration.binding, object] {
                    issues.extend(program.changes_after(declaration, binding, |_| false, &message));
                }
                if program.stores_no_such_function(&declaration.binding, object) {
                    issues.push(SemanticIssue {
                        kind: SemanticIssueKind::InvalidDeclaration,
                        message: format!(
                            "declare() says that `{name}` names a function in `{}`, but the code stores something else there",
                            object.name
                        ),
                        span: Some(declaration.span),
                    });
                }
            }
            DeclaredDomain::ErrorMessagesOnly => issues.extend(
                program
                    .uses_beyond_error_messages(declaration)
                    .into_iter()
                    .map(|span| SemanticIssue {
                        kind: SemanticIssueKind::InvalidDeclaration,
                        message: format!(
                            "declare() says that `{name}` is used only in error messages, but this runs or changes what it finds"
                        ),
                        span: Some(span),
                    }),
            ),
            DeclaredDomain::Strings(_) | DeclaredDomain::Callables(_) => {}
        }
    }
    issues
}

struct Program<'a> {
    index: &'a SemanticIndex,
    expressions: &'a [AnyRExpression],
    values: &'a LocalValues<'a>,
}

const RUNS_OR_CHANGES: &[&str] = &[
    "Map",
    "Reduce",
    "Filter",
    "assign",
    "attach",
    "delayedAssign",
    "do.call",
    "eval",
    "eval.parent",
    "evalq",
    "list2env",
    "local",
    "makeActiveBinding",
    "match.fun",
    "remove",
    "rm",
    "source",
    "sys.source",
    "with",
    "within",
];

const FINDS_FUNCTIONS: &[&str] = &["get", "get0", "mget", "sys.function"];

pub(super) fn error_message_code(
    index: &SemanticIndex,
    declarations: &[BindingDeclaration],
) -> Vec<TextRange> {
    declarations
        .iter()
        .filter(|declaration| declaration.domain == DeclaredDomain::ErrorMessagesOnly)
        .filter_map(|declaration| declaring_function(index, declaration))
        .collect()
}

fn declaring_function(
    index: &SemanticIndex,
    declaration: &BindingDeclaration,
) -> Option<TextRange> {
    let scope = index
        .scope_ids()
        .find(|scope| lexical_scope(*scope) == declaration.declaring_scope)?;
    let range = index.scope(scope).range();
    Some(TextRange::new(
        text_offset(range.start()),
        text_offset(range.end()),
    ))
}

impl Program<'_> {
    fn changes_after(
        &self,
        declaration: &BindingDeclaration,
        binding: &LexicalBindingId,
        keeps_the_promise: impl Fn(&AnyRExpression) -> bool,
        message: &str,
    ) -> Vec<SemanticIssue> {
        let definitions = self.definitions(binding);
        if !definitions
            .iter()
            .any(|definition| definition.start < declaration.span.start)
        {
            return Vec::new();
        }
        let modified = self
            .expressions
            .iter()
            .filter(|expression| {
                !keeps_the_promise(expression)
                    && modified_name(expression)
                        .is_some_and(|name| self.names(expression, &name, binding))
            })
            .map(ast_span);
        definitions
            .iter()
            .copied()
            .chain(modified)
            .filter(|change| change.start > declaration.span.start)
            .map(|change| SemanticIssue {
                kind: SemanticIssueKind::InvalidDeclaration,
                message: message.to_owned(),
                span: Some(change),
            })
            .collect()
    }

    fn definitions(&self, binding: &LexicalBindingId) -> Vec<TextRange> {
        self.index
            .scope_ids()
            .filter(|scope| lexical_scope(*scope) == binding.defining_scope)
            .flat_map(|scope| {
                self.index
                    .definitions(scope)
                    .iter()
                    .filter(move |(_, definition)| {
                        self.index.symbols(scope).symbol(definition.symbol()).name()
                            == binding.name.as_str()
                    })
                    .map(|(_, definition)| {
                        let range = definition.range();
                        TextRange::new(text_offset(range.start()), text_offset(range.end()))
                    })
            })
            .collect()
    }

    fn names(&self, near: &AnyRExpression, name: &str, binding: &LexicalBindingId) -> bool {
        let (scope, _) = self
            .index
            .scope_at(near.syntax().text_trimmed_range().start());
        lexical_binding(self.index, name, scope).as_ref() == Some(binding)
    }

    fn values_given_to(&self, binding: &LexicalBindingId) -> Vec<AnyRExpression> {
        self.expressions
            .iter()
            .flat_map(|expression| {
                names_with_values(expression)
                    .into_iter()
                    .filter(move |(name, _)| self.names(expression, name, binding))
            })
            .map(|(_, value)| value)
            .collect()
    }

    fn uses_beyond_error_messages(&self, declaration: &BindingDeclaration) -> Vec<TextRange> {
        let Some(code) = declaring_function(self.index, declaration) else {
            return Vec::new();
        };
        self.expressions
            .iter()
            .filter(|expression| code.contains_range(ast_span(*expression)))
            .filter(|expression| match expression {
                AnyRExpression::RCall(call) => {
                    let Ok(callee) = call.function() else {
                        return false;
                    };
                    self.finds_a_function(&callee)
                        || self.comes_from(&callee, &declaration.binding)
                        || call_name(call).is_some_and(|name| {
                            RUNS_OR_CHANGES.contains(&name.as_str())
                                && call.arguments().is_ok_and(|arguments| {
                                    arguments.items().iter().any(|argument| {
                                        argument
                                            .ok()
                                            .and_then(|argument| argument.value())
                                            .is_some_and(|value| {
                                                self.finds_a_function(&value)
                                                    || self.comes_from(&value, &declaration.binding)
                                            })
                                    })
                                })
                        })
                }
                _ => replacement_target(expression)
                    .and_then(|target| replaced_object(&target))
                    .is_some_and(|object| self.comes_from(&object, &declaration.binding)),
            })
            .map(ast_span)
            .collect()
    }

    fn finds_a_function(&self, value: &AnyRExpression) -> bool {
        let finds = |value: &AnyRExpression| {
            matches!(value, AnyRExpression::RCall(call)
                if call_name(call).is_some_and(|name| FINDS_FUNCTIONS.contains(&name.as_str())))
        };
        finds(value) || self.values.of(value).expressions.iter().any(finds)
    }

    fn comes_from(&self, value: &AnyRExpression, binding: &LexicalBindingId) -> bool {
        self.mentions(value, binding)
            || self
                .values
                .of(value)
                .expressions
                .iter()
                .any(|origin| self.mentions(origin, binding))
    }

    fn mentions(&self, value: &AnyRExpression, binding: &LexicalBindingId) -> bool {
        value
            .syntax()
            .descendants()
            .filter_map(AnyRExpression::cast)
            .any(|part| {
                matches!(part, AnyRExpression::RIdentifier(_))
                    && node_name(&part).is_some_and(|name| self.names(&part, &name, binding))
            })
    }

    fn stores_no_such_function(&self, name: &LexicalBindingId, object: &LexicalBindingId) -> bool {
        let mut stored = self
            .values_given_to(object)
            .iter()
            .flat_map(listed_members)
            .collect::<Vec<_>>();
        stored.extend(self.expressions.iter().filter_map(|expression| {
            let target = replacement_target(expression)?;
            let owner = node_name(&replaced_object(&target)?)?;
            self.names(expression, &owner, object)
                .then(|| Some((member_name(&target)?, replacement_value(expression)?)))?
        }));
        let wanted = self
            .values_given_to(name)
            .iter()
            .map(|value| match static_arg_of(value) {
                Some(StaticArg::String(name)) => Some(name),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
            .unwrap_or_default();
        if wanted.is_empty() {
            return !stored.is_empty() && stored.iter().all(|(_, value)| is_constant(value));
        }
        wanted.iter().any(|wanted| {
            stored
                .iter()
                .any(|(member, value)| member == wanted.as_str() && is_constant(value))
        })
    }
}

fn listed_members(value: &AnyRExpression) -> Vec<(String, AnyRExpression)> {
    let AnyRExpression::RCall(call) = value else {
        return Vec::new();
    };
    if call_name(call).as_deref() != Some("list") {
        return Vec::new();
    }
    call.arguments()
        .into_iter()
        .flat_map(|arguments| {
            arguments
                .items()
                .iter()
                .filter_map(|argument| {
                    let argument = argument.ok()?;
                    let name = argument_name(&argument.name_clause()?.name().ok()?)?;
                    Some((name, argument.value()?))
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

fn is_constant(value: &AnyRExpression) -> bool {
    matches!(
        value,
        AnyRExpression::AnyRValue(_)
            | AnyRExpression::RNullExpression(_)
            | AnyRExpression::RTrueExpression(_)
            | AnyRExpression::RFalseExpression(_)
    )
}

fn keeps_the_class(expression: &AnyRExpression, classes: &[Vec<String>]) -> bool {
    let has_implicit_class = classes.iter().flatten().any(|class| {
        matches!(
            class.as_str(),
            "array"
                | "character"
                | "complex"
                | "double"
                | "expression"
                | "function"
                | "integer"
                | "list"
                | "logical"
                | "matrix"
                | "NULL"
                | "numeric"
                | "raw"
        )
    });
    match replacement_target(expression) {
        Some(
            AnyRExpression::RSubset(_)
            | AnyRExpression::RSubset2(_)
            | AnyRExpression::RExtractExpression(_),
        ) => !has_implicit_class,
        Some(AnyRExpression::RCall(call)) => {
            let Some(callee) = call.function().ok().as_ref().and_then(callable_name) else {
                return false;
            };
            match callee.name.as_str() {
                "names" => true,
                "attr" => call.arguments().is_ok_and(|arguments| {
                    let values = arguments
                        .items()
                        .iter()
                        .filter_map(|argument| argument.ok()?.value())
                        .skip(1)
                        .collect::<Vec<_>>();
                    literal_strings(&values).is_some_and(|names| {
                        matches!(names.as_slice(), [name] if name != "class" && name != "dim")
                    })
                }),
                _ => false,
            }
        }
        _ => false,
    }
}
