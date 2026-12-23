use super::declarations::{callable_name, literal_strings};
use super::enclosures::{modified_name, replacement_target};
use super::{ast_span, lexical_binding, lexical_scope, text_offset};
use crate::syntax::facts::{BindingDeclaration, DeclaredDomain, SemanticIssue, SemanticIssueKind};
use crate::syntax::source::TextRange;
use air_r_syntax::AnyRExpression;
use biome_rowan::{AstNode, AstSeparatedList};
use oak_semantic::semantic_index::SemanticIndex;

pub(super) fn contradicted_declarations(
    index: &SemanticIndex,
    expressions: &[AnyRExpression],
    declarations: &[BindingDeclaration],
) -> Vec<SemanticIssue> {
    let mut issues = Vec::new();
    for declaration in declarations {
        let DeclaredDomain::Classes(classes) = &declaration.domain else {
            continue;
        };
        let definitions = index
            .scope_ids()
            .filter(|scope| lexical_scope(*scope) == declaration.binding.defining_scope)
            .flat_map(|scope| {
                index
                    .definitions(scope)
                    .iter()
                    .filter(move |(_, definition)| {
                        index.symbols(scope).symbol(definition.symbol()).name()
                            == declaration.binding.name.as_str()
                    })
                    .map(|(_, definition)| {
                        let range = definition.range();
                        TextRange::new(text_offset(range.start()), text_offset(range.end()))
                    })
            })
            .collect::<Vec<_>>();
        if !definitions
            .iter()
            .any(|definition| definition.start < declaration.span.start)
        {
            continue;
        }
        let modified = expressions
            .iter()
            .filter(|expression| {
                !keeps_the_class(expression, classes)
                    && modified_name(expression).is_some_and(|name| {
                        let (scope, _) =
                            index.scope_at(expression.syntax().text_trimmed_range().start());
                        lexical_binding(index, &name, scope).as_ref() == Some(&declaration.binding)
                    })
            })
            .map(ast_span);
        issues.extend(
            definitions
                .iter()
                .copied()
                .chain(modified)
                .filter(|change| change.start > declaration.span.start)
                .map(|change| SemanticIssue {
                    kind: SemanticIssueKind::InvalidDeclaration,
                    message: format!(
                        "`{}` changes after declare() gives its class, so the declaration may no longer hold",
                        declaration.binding.name
                    ),
                    span: Some(change),
                }),
        );
    }
    issues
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
