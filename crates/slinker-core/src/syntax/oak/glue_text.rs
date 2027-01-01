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
use std::collections::HashSet;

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

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum TextEnvironment {
    OwnFrame,
    CallerFrame,
    Parameter(Atom),
    Unknown,
}

pub(crate) fn text_pieces(source: &TextSource<'_>, place: TextPlace<'_>) -> Vec<TextPiece> {
    read_place(source, place, |reader, text| {
        let Some(text) = text else {
            return match place {
                TextPlace::Argument(_) => vec![TextPiece::Unknown],
                TextPlace::DefaultOf(_) => Vec::new(),
            };
        };
        reader.read(text);
        std::mem::take(&mut reader.pieces)
    })
    .unwrap_or_else(|| vec![TextPiece::Unknown])
}

pub(crate) fn text_environment(source: &TextSource<'_>, place: TextPlace<'_>) -> TextEnvironment {
    read_place(source, place, |reader, environment| {
        environment.map_or(TextEnvironment::Unknown, |environment| {
            reader.environment(environment)
        })
    })
    .unwrap_or(TextEnvironment::Unknown)
}

fn read_place<T>(
    source: &TextSource<'_>,
    place: TextPlace<'_>,
    read: impl FnOnce(&mut TextReader<'_>, Option<&AnyRExpression>) -> T,
) -> Option<T> {
    let parsed = parse(source.code, RParserOptions::default());
    if !parsed.diagnostics().is_empty() {
        return None;
    }
    let root = parsed.tree();
    let index = build_semantic_index(&root, source.context);
    let expressions = expressions(&root).ok()?;
    let calls = function_calls(&IndexedNodes::new(&expressions), &index).ok()?;
    let declarations = collect_declarations(&calls, source.context, &index);
    let values = LocalValues::collect(
        ValueOrigins::new(&root, &index),
        &calls,
        source.context,
        &index,
        &expressions,
        &declarations,
    );
    let found = match place {
        TextPlace::Argument(span) => expressions
            .iter()
            .find(|expression| ast_span(*expression) == span)
            .cloned(),
        TextPlace::DefaultOf(parameter) => default_of(&root, parameter),
    };
    let mut reader = TextReader {
        context: source.context,
        index: &index,
        values: &values,
        seen: Vec::new(),
        pieces: Vec::new(),
    };
    Some(read(&mut reader, found.as_ref()))
}

pub(crate) fn local_names(source: &TextSource<'_>) -> HashSet<String> {
    let root = parse(source.code, RParserOptions::default()).tree();
    let index = build_semantic_index(&root, source.context);
    index
        .scope_ids()
        .flat_map(|scope| {
            index
                .definitions(scope)
                .iter()
                .map(move |(_, definition)| (scope, definition.symbol()))
        })
        .map(|(scope, symbol)| index.symbols(scope).symbol(symbol).name().to_owned())
        .collect()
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

    fn environment(&self, expression: &AnyRExpression) -> TextEnvironment {
        let start = expression.syntax().text_trimmed_range().start();
        match expression {
            AnyRExpression::RIdentifier(_) => match self.parameter(expression) {
                Some(name) => TextEnvironment::Parameter(name),
                None => TextEnvironment::Unknown,
            },
            AnyRExpression::RCall(call) => {
                let has_arguments = call
                    .arguments()
                    .map_or(true, |arguments| arguments.items().iter().next().is_some());
                let name = call
                    .function()
                    .ok()
                    .filter(|function| !has_arguments && self.is_base(function))
                    .and_then(|function| node_name(&function));
                match name.as_deref() {
                    Some("environment") => TextEnvironment::OwnFrame,
                    Some("parent.frame")
                        if is_outer_function(self.index, self.index.scope_at(start).0) =>
                    {
                        TextEnvironment::CallerFrame
                    }
                    _ => TextEnvironment::Unknown,
                }
            }
            _ => TextEnvironment::Unknown,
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
        if let Some(parameter) = self.parameter(name) {
            return self.pieces.push(TextPiece::Parameter(parameter));
        }
        let origins = self.values.of(name);
        if !origins.is_complete || !origins.free_names.is_empty() {
            return self.pieces.push(TextPiece::Unknown);
        }
        for origin in &origins.expressions {
            self.read(origin);
        }
    }

    fn parameter(&self, name: &AnyRExpression) -> Option<Atom> {
        let (scope, use_id, _) = self
            .index
            .use_at(name.syntax().text_trimmed_range().start())?;
        let mut definitions = self.index.reaching_definitions(scope, use_id).peekable();
        definitions.peek()?;
        let is_parameter = definitions.all(|(scope, definition)| {
            is_outer_function(self.index, scope)
                && matches!(
                    self.index.definitions(scope)[definition].kind(),
                    DefinitionKind::Parameter(_)
                )
        });
        (is_parameter && !self.values.may_be_overwritten(scope, use_id))
            .then(|| node_name(name).map(Atom::from))
            .flatten()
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

#[derive(Debug, Default)]
pub(crate) struct GlueCode {
    pub(crate) names: Vec<QuotedName>,
    pub(crate) called: Vec<BindingName>,
    pub(crate) passed: Vec<BindingName>,
    pub(crate) is_only_names_and_calls: bool,
}

pub(crate) fn glue_code(text: &str, span: TextRange) -> GlueCode {
    let mut code = GlueCode {
        is_only_names_and_calls: true,
        ..GlueCode::default()
    };
    let mut start = 0;
    while let Some(open) = text[start..].find('{').map(|offset| start + offset) {
        start = open + 1;
        let parsed = text[open..]
            .match_indices('}')
            .map(|(close, _)| &text[open..=open + close])
            .find_map(|braced| {
                let parsed = parse(braced, RParserOptions::default());
                parsed
                    .diagnostics()
                    .is_empty()
                    .then(|| (braced.len(), parsed.tree()))
            });
        if let Some((length, root)) = parsed {
            start = open + length;
            code.add(&root, span);
        }
    }
    code
}

impl GlueCode {
    fn add(&mut self, root: &RRoot, span: TextRange) {
        let names = names_in(root);
        let mut callees = Vec::new();
        self.is_only_names_and_calls &= statement_expressions(&root.statements())
            .all(|statement| collect_callees(&statement, &mut callees));
        if !callees.is_empty() {
            self.is_only_names_and_calls &= names.iter().all(|(package, _)| package.is_none());
            self.passed.extend(
                names
                    .iter()
                    .map(|(_, name)| name.clone())
                    .filter(|name| !callees.contains(name)),
            );
        }
        self.called.extend(callees);
        self.names
            .extend(names.into_iter().map(|(package, name)| QuotedName {
                package,
                name,
                span,
            }));
    }
}

fn collect_callees(expression: &AnyRExpression, callees: &mut Vec<BindingName>) -> bool {
    match expression {
        AnyRExpression::AnyRValue(_)
        | AnyRExpression::RNullExpression(_)
        | AnyRExpression::RTrueExpression(_)
        | AnyRExpression::RFalseExpression(_)
        | AnyRExpression::RIdentifier(_)
        | AnyRExpression::RNamespaceExpression(_) => true,
        AnyRExpression::RParenthesizedExpression(inner) => inner
            .body()
            .is_ok_and(|body| collect_callees(&body, callees)),
        AnyRExpression::RBracedStatements(block) => statement_expressions(&block.statements())
            .all(|statement| collect_callees(&statement, callees)),
        AnyRExpression::RCall(call) => {
            let (Ok(function @ AnyRExpression::RIdentifier(_)), Ok(arguments)) =
                (call.function(), call.arguments())
            else {
                return false;
            };
            let Some(name) = node_name(&function) else {
                return false;
            };
            callees.push(BindingName::from(name));
            arguments.items().iter().all(|argument| {
                argument.is_ok_and(|argument| {
                    argument
                        .value()
                        .is_none_or(|value| collect_callees(&value, callees))
                })
            })
        }
        _ => is_plural(expression),
    }
}

fn is_plural(expression: &AnyRExpression) -> bool {
    expression
        .syntax()
        .text_trimmed()
        .to_string()
        .starts_with('?')
        && expression
            .syntax()
            .descendants()
            .filter_map(AnyRExpression::cast)
            .all(|part| {
                matches!(
                    part,
                    AnyRExpression::RUnaryExpression(_)
                        | AnyRExpression::RBinaryExpression(_)
                        | AnyRExpression::RIdentifier(_)
                        | AnyRExpression::AnyRValue(_)
                )
            })
        && expression
            .syntax()
            .text_trimmed()
            .to_string()
            .chars()
            .all(|character| {
                character.is_alphanumeric()
                    || character.is_whitespace()
                    || "?/._'\"".contains(character)
            })
}

type CodeName = (Option<PackageName>, BindingName);

fn names_in(root: &RRoot) -> Vec<CodeName> {
    root.syntax()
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
                Some((None, BindingName::from(node_name(&expression)?)))
            }
            _ => None,
        })
        .collect()
}
