use super::ast_span;
use super::census::{IndexedNodes, expressions, function_calls, node_name};
use super::context::OakParseContext;
use super::declarations::collect_declarations;
use super::overwrites::LocalValues;
use super::{build_semantic_index, outer_function, parameter_name, statement_expressions};
use crate::package::{Atom, BindingName, PackageName};
use crate::syntax::facts::QuotedName;
use crate::syntax::source::TextRange;
use air_r_parser::{RParserOptions, parse};
use air_r_syntax::{AnyRExpression, AnyRValue, RCall, RNamespaceExpression, RRoot};
use biome_rowan::{AstNode, AstSeparatedList};
use oak_semantic::semantic_index::{DefinitionKind, ScopeId, SemanticIndex};
use oak_semantic::value_origins::ValueOrigins;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TextPiece {
    Literal(Atom),
    Parameter(Atom),
    Unknown,
}

pub(crate) struct TextSource<'a> {
    pub(crate) code: &'a str,
    pub(crate) context: &'a OakParseContext,
}

#[derive(Clone, Copy)]
pub(crate) enum TextPlace<'a> {
    Argument(TextRange),
    DefaultOf(&'a str),
}

pub(crate) fn text_pieces(source: &TextSource<'_>, place: TextPlace<'_>) -> Vec<TextPiece> {
    let parsed = parse(source.code, RParserOptions::default());
    if !parsed.diagnostics().is_empty() {
        return vec![TextPiece::Unknown];
    }
    let root = parsed.tree();
    let index = build_semantic_index(&root, source.context);
    let Ok(expressions) = expressions(&root) else {
        return vec![TextPiece::Unknown];
    };
    let Ok(calls) = function_calls(&IndexedNodes::new(&expressions), &index) else {
        return vec![TextPiece::Unknown];
    };
    let declarations = collect_declarations(&calls, source.context, &index);
    let values = LocalValues::collect(
        ValueOrigins::new(&root, &index),
        &calls,
        source.context,
        &index,
        &expressions,
        &declarations,
    );
    let text = match place {
        TextPlace::Argument(span) => expressions
            .iter()
            .find(|expression| ast_span(*expression) == span)
            .cloned(),
        TextPlace::DefaultOf(parameter) => match default_of(&root, parameter) {
            Some(default) => Some(default),
            None => return Vec::new(),
        },
    };
    let Some(text) = text else {
        return vec![TextPiece::Unknown];
    };
    let mut reader = TextReader {
        context: source.context,
        index: &index,
        values: &values,
        seen: Vec::new(),
        pieces: Vec::new(),
    };
    reader.read(&text);
    reader.pieces
}

fn default_of(root: &RRoot, name: &str) -> Option<AnyRExpression> {
    statement_expressions(&root.statements())
        .find_map(|expression| outer_function(&expression))?
        .parameters()
        .ok()?
        .items()
        .iter()
        .filter_map(Result::ok)
        .find(|parameter| {
            parameter
                .name()
                .ok()
                .and_then(|name| parameter_name(&name))
                .is_some_and(|parameter| parameter == name)
        })?
        .default()?
        .value()
        .ok()
}

struct TextReader<'a> {
    context: &'a OakParseContext,
    index: &'a SemanticIndex,
    values: &'a LocalValues<'a>,
    seen: Vec<TextRange>,
    pieces: Vec<TextPiece>,
}

impl TextReader<'_> {
    fn read(&mut self, expression: &AnyRExpression) {
        let span = ast_span(expression);
        if self.seen.contains(&span) {
            return;
        }
        self.seen.push(span);
        match expression {
            AnyRExpression::AnyRValue(AnyRValue::RStringValue(value)) => {
                let text = oak_semantic::literal::string_value(value)
                    .filter(|text| has_balanced_braces(text));
                self.pieces.push(text.map_or(TextPiece::Unknown, |text| {
                    TextPiece::Literal(Atom::from(text))
                }));
            }
            AnyRExpression::AnyRValue(_)
            | AnyRExpression::RNullExpression(_)
            | AnyRExpression::RTrueExpression(_)
            | AnyRExpression::RFalseExpression(_) => {}
            AnyRExpression::RDots(_) => {
                let (scope, _) = self
                    .index
                    .scope_at(expression.syntax().text_trimmed_range().start());
                self.pieces.push(if is_outer_function(self.index, scope) {
                    TextPiece::Parameter("...".into())
                } else {
                    TextPiece::Unknown
                });
            }
            AnyRExpression::RIdentifier(_) => self.read_name(expression),
            AnyRExpression::RParenthesizedExpression(inner) => match inner.body() {
                Ok(body) => self.read(&body),
                Err(_) => self.pieces.push(TextPiece::Unknown),
            },
            AnyRExpression::RBracedStatements(block) => {
                if let Some(last) = statement_expressions(&block.statements()).last() {
                    self.read(&last);
                }
            }
            AnyRExpression::RIfStatement(statement) => {
                let alternative = statement
                    .else_clause()
                    .and_then(|clause| clause.alternative().ok());
                for branch in [statement.consequence().ok(), alternative]
                    .into_iter()
                    .flatten()
                {
                    self.read(&branch);
                }
            }
            AnyRExpression::RCall(call) => self.read_call(call),
            _ => self.pieces.push(TextPiece::Unknown),
        }
    }

    fn read_call(&mut self, call: &RCall) {
        let name = call
            .function()
            .ok()
            .filter(|function| self.is_base(function))
            .and_then(|function| node_name(&function));
        match name.as_deref() {
            Some("c" | "list" | "unlist" | "paste" | "paste0" | "as.character") => {
                let Ok(arguments) = call.arguments() else {
                    return self.pieces.push(TextPiece::Unknown);
                };
                for value in arguments
                    .items()
                    .iter()
                    .filter_map(|argument| argument.ok()?.value())
                {
                    self.read(&value);
                }
            }
            Some("length" | "nchar" | "nrow" | "ncol" | "NROW" | "NCOL") => {}
            _ => self.pieces.push(TextPiece::Unknown),
        }
    }

    fn is_base(&self, function: &AnyRExpression) -> bool {
        matches!(function, AnyRExpression::RIdentifier(_))
            && node_name(function).is_some_and(|name| self.context.resolves_to_base(&name))
            && self
                .index
                .use_at(function.syntax().text_trimmed_range().start())
                .is_some_and(|(scope, use_id, _)| {
                    self.index
                        .reaching_definitions(scope, use_id)
                        .next()
                        .is_none()
                })
    }

    fn read_name(&mut self, name: &AnyRExpression) {
        let Some((scope, use_id, _)) = self
            .index
            .use_at(name.syntax().text_trimmed_range().start())
        else {
            return self.pieces.push(TextPiece::Unknown);
        };
        let definitions = self
            .index
            .reaching_definitions(scope, use_id)
            .map(|(scope, definition)| {
                let is_parameter = matches!(
                    self.index.definitions(scope)[definition].kind(),
                    DefinitionKind::Parameter(_)
                );
                (scope, is_parameter)
            })
            .collect::<Vec<_>>();
        if !definitions.is_empty()
            && definitions
                .iter()
                .all(|(scope, is_parameter)| *is_parameter && is_outer_function(self.index, *scope))
            && !self.values.may_be_overwritten(scope, use_id)
            && let Some(name) = node_name(name)
        {
            return self.pieces.push(TextPiece::Parameter(name.into()));
        }
        let origins = self.values.of(name);
        if !origins.is_complete || !origins.free_names.is_empty() {
            return self.pieces.push(TextPiece::Unknown);
        }
        for origin in &origins.expressions {
            self.read(origin);
        }
    }
}

fn is_outer_function(index: &SemanticIndex, scope: ScopeId) -> bool {
    index
        .scope(scope)
        .parent()
        .is_some_and(|file| index.scope(file).parent().is_none())
}

fn has_balanced_braces(text: &str) -> bool {
    let mut depth = 0_usize;
    for character in text.chars() {
        match character {
            '{' => depth += 1,
            '}' => match depth.checked_sub(1) {
                Some(outer) => depth = outer,
                None => return false,
            },
            _ => {}
        }
    }
    depth == 0
}

pub(crate) fn names_in_glue_text(text: &str, span: TextRange) -> Vec<QuotedName> {
    let mut names = Vec::new();
    let mut start = 0;
    while let Some(open) = text[start..].find('{').map(|offset| start + offset) {
        start = open + 1;
        let code = text[open..]
            .match_indices('}')
            .map(|(close, _)| &text[open..=open + close])
            .find_map(|code| Some((code.len(), names_in_code(code)?)));
        if let Some((length, found)) = code {
            start = open + length;
            names.extend(found.into_iter().map(|(package, name)| QuotedName {
                package,
                name,
                span,
            }));
        }
    }
    names
}

type CodeName = (Option<PackageName>, BindingName);

fn names_in_code(code: &str) -> Option<Vec<CodeName>> {
    let parsed = parse(code, RParserOptions::default());
    if !parsed.diagnostics().is_empty() {
        return None;
    }
    Some(
        parsed
            .tree()
            .syntax()
            .descendants()
            .filter_map(AnyRExpression::cast)
            .filter_map(|expression| match &expression {
                AnyRExpression::RNamespaceExpression(namespace) => Some((
                    Some(PackageName::from(node_name(&namespace.left().ok()?)?)),
                    BindingName::from(node_name(&namespace.right().ok()?)?),
                )),
                AnyRExpression::RIdentifier(identifier)
                    if !identifier
                        .syntax()
                        .parent()
                        .is_some_and(|parent| RNamespaceExpression::can_cast(parent.kind())) =>
                {
                    Some((None, BindingName::from(node_name(identifier)?)))
                }
                _ => None,
            })
            .collect(),
    )
}
