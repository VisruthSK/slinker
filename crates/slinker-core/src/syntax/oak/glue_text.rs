use super::ast_span;
use super::census::{IndexedNodes, expressions, function_calls, node_name};
use super::context::OakParseContext;
use super::declarations::collect_declarations;
use super::overwrites::LocalValues;
use super::{
    OakParser, build_semantic_index, outer_function, parameter_name, statement_expressions,
    text_offset,
};
use crate::package::Atom;
use crate::syntax::facts::{
    BindingDeclaration, CallArgument, ParsedExpression, ParsedRFile, SemanticIssue,
};
use crate::syntax::source::{SourceId, TextRange};
use air_r_parser::{RParserOptions, parse};
use air_r_syntax::{AnyRExpression, AnyRValue, RCall, RRoot};
use biome_rowan::{AstNode, AstSeparatedList};
use oak_semantic::semantic_index::{DefinitionKind, ScopeId, SemanticIndex};
use oak_semantic::value_origins::ValueOrigins;
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TextPiece {
    Literal(TextRange),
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
                self.pieces
                    .push(if oak_semantic::literal::string_value(value).is_some() {
                        TextPiece::Literal(span)
                    } else {
                        TextPiece::Unknown
                    });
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

pub(crate) const UNREADABLE: &str = "text whose `{}` parts slinker cannot tell apart";
const CHANGES_ITS_FUNCTION: &str =
    "text whose code changes what the rest of the function it is written in does";
const NAMES_MAY_CHANGE: &str = "text that may be evaluated after a name its code uses has changed";

pub(crate) struct LiteralText {
    pub(crate) span: TextRange,
    pub(crate) given_to: TextRange,
}

pub(crate) enum TextCode {
    Absent,
    Written { code: String, facts: ParsedRFile },
    Blocked(&'static str),
}

pub(crate) fn code_in_text(
    id: SourceId,
    source: &TextSource<'_>,
    literal: &LiteralText,
) -> TextCode {
    let Some(text) = source
        .code
        .get(literal.span.start..literal.span.end)
        .and_then(WrittenText::read)
    else {
        return TextCode::Blocked(UNREADABLE);
    };
    if text.code.is_empty() {
        return TextCode::Absent;
    }
    written_code(id, source, literal, &text).unwrap_or_else(TextCode::Blocked)
}

fn written_code(
    id: SourceId,
    source: &TextSource<'_>,
    literal: &LiteralText,
    text: &WrittenText,
) -> Result<TextCode, &'static str> {
    let parsed = |block: String| -> Result<_, &'static str> {
        let mut code = source.code.to_owned();
        code.replace_range(literal.span.start..literal.span.end, &block);
        let parsed = OakParser
            .parse_binding_with_context(id, &code, source.context)
            .map_err(|_| UNREADABLE)?;
        Ok((code, parsed))
    };
    let (code, with_code) = parsed(text.as_block())?;
    let (_, without_code) = parsed(text.as_empty_block())?;
    let index = build_semantic_index(
        &parse(&code, RParserOptions::default()).tree(),
        source.context,
    );
    if defines_names(&index, literal.span) {
        return Err(CHANGES_ITS_FUNCTION);
    }
    if !names_keep_their_meaning(&index, literal) {
        return Err(NAMES_MAY_CHANGE);
    }
    let block = TextRange::new(
        literal.span.start + WrittenText::BEFORE_BLOCK.len(),
        literal.span.end,
    );
    let (inside, around) = split_at(with_code, block);
    let (_, expected) = split_at(without_code, block);
    if around != expected {
        return Err(CHANGES_ITS_FUNCTION);
    }
    Ok(TextCode::Written {
        code,
        facts: inside,
    })
}

#[derive(PartialEq)]
struct FactsAround {
    expressions: Vec<ParsedExpression>,
    issues: Vec<SemanticIssue>,
    declarations: Vec<BindingDeclaration>,
}

fn split_at(mut parsed: ParsedRFile, text: TextRange) -> (ParsedRFile, FactsAround) {
    let inside = parsed
        .facts
        .expressions
        .iter_mut()
        .map(|expression| expression.split_off(text))
        .collect();
    let mut around = std::mem::replace(&mut parsed.facts.expressions, inside);
    for expression in &mut around {
        expression.used_parameters.clear();
        for argument in expression.calls.arguments_mut() {
            if argument.span.is_some_and(|span| span.contains_range(text)) {
                *argument = CallArgument {
                    value: None,
                    name: argument.name.take(),
                    span: argument.span,
                    functions: None,
                    is_function_literal: false,
                    is_checked_function: false,
                    binding: None,
                };
            }
        }
    }
    let (inside, issues) = std::mem::take(&mut parsed.facts.issues)
        .into_iter()
        .partition(|issue| issue.span.is_some_and(|span| text.contains_range(span)));
    parsed.facts.issues = inside;
    let declarations = parsed.facts.declarations.clone();
    (
        parsed,
        FactsAround {
            expressions: around,
            issues,
            declarations,
        },
    )
}

fn is_inside(outer: TextRange, inner: biome_rowan::TextRange) -> bool {
    outer.contains_range(TextRange::new(
        text_offset(inner.start()),
        text_offset(inner.end()),
    ))
}

fn defines_names(index: &SemanticIndex, text: TextRange) -> bool {
    index
        .scope_ids()
        .filter(|scope| !is_inside(text, index.scope(*scope).range()))
        .any(|scope| {
            index
                .definitions(scope)
                .iter()
                .any(|(_, definition)| is_inside(text, definition.range()))
        })
}

fn names_keep_their_meaning(index: &SemanticIndex, literal: &LiteralText) -> bool {
    let is_given_directly = literal.given_to.contains_range(literal.span);
    index.scope_ids().all(|scope| {
        index
            .uses(scope)
            .iter()
            .filter(|(_, used)| is_inside(literal.span, used.range()))
            .all(|(use_id, used)| {
                let name = index.symbols(scope).symbol(used.symbol()).name();
                let reaching = index
                    .reaching_definitions(scope, use_id)
                    .collect::<HashSet<_>>();
                index
                    .ancestor_scope_ids(scope)
                    .filter(|owner| !is_inside(literal.span, index.scope(*owner).range()))
                    .filter_map(|owner| Some((owner, index.symbols(owner).id(name)?)))
                    .all(|(owner, symbol)| {
                        index
                            .definitions(owner)
                            .iter()
                            .filter(|(_, definition)| definition.symbol() == symbol)
                            .all(|(id, definition)| {
                                if is_given_directly {
                                    !is_inside(literal.given_to, definition.range())
                                } else {
                                    reaching.contains(&(owner, id))
                                }
                            })
                    })
            })
    })
}

struct WrittenText {
    length: usize,
    code: Vec<WrittenCode>,
}

struct WrittenCode {
    start: usize,
    line: String,
}

impl WrittenCode {
    fn new(start: usize, written: &str, code: &str) -> Option<Self> {
        let padding = written.len().checked_sub(code.len())?;
        Some(Self {
            start,
            line: format!("{code}{}\n", " ".repeat(padding)),
        })
    }
}

impl WrittenText {
    const BEFORE_BLOCK: &'static str = "!";

    fn read(literal: &str) -> Option<Self> {
        let quote = literal
            .chars()
            .next()
            .filter(|quote| matches!(quote, '"' | '\''))?;
        let content = literal.strip_prefix(quote)?.strip_suffix(quote)?;
        let braces = |text: &str| text.matches(['{', '}']).count();
        if braces(content) != braces(&decoded(quote, content)?) {
            return None;
        }
        let mut code = Vec::new();
        read_braces(quote, content, 1, &mut code)?;
        Some(Self {
            length: literal.len(),
            code,
        })
    }

    fn as_empty_block(&self) -> String {
        let before = Self::BEFORE_BLOCK;
        let padding = self.length - before.len() - "{}".len();
        format!("{before}{{{}}}", " ".repeat(padding))
    }

    fn as_block(&self) -> String {
        let mut block = self.as_empty_block();
        for WrittenCode { start, line } in &self.code {
            block.replace_range(*start..start + line.len(), line);
        }
        block
    }
}

fn decoded(quote: char, content: &str) -> Option<String> {
    let literal = parse(
        &format!("{quote}{content}{quote}"),
        RParserOptions::default(),
    );
    match statement_expressions(&literal.tree().statements()).next()? {
        AnyRExpression::AnyRValue(AnyRValue::RStringValue(value)) => {
            oak_semantic::literal::string_value(&value)
        }
        _ => None,
    }
}

fn read_braces(quote: char, text: &str, offset: usize, found: &mut Vec<WrittenCode>) -> Option<()> {
    let mut start = 0;
    while let Some(open) = text[start..].find('{').map(|open| start + open + 1) {
        if text[open..].starts_with('{') {
            start = open + 1;
            continue;
        }
        let close = open + closing_brace(&text[open..])?;
        let written = &text[open..close];
        start = close + 1;
        let code = decoded(quote, written)?;
        if is_plural(&code) {
            continue;
        }
        let parsed = parse(&code, RParserOptions::default());
        if parsed.diagnostics().is_empty() {
            let root = parsed.tree();
            if root.syntax().has_comments_descendants() {
                return None;
            }
            if statement_expressions(&root.statements()).any(|statement| !is_constant(&statement)) {
                found.push(WrittenCode::new(offset + open, written, &code)?);
            }
        } else if let Some(styled) = styled_text(written) {
            let skipped = written.len() - styled.len();
            read_braces(quote, styled, offset + open + skipped, found)?;
        } else if !code.starts_with('?') {
            return None;
        }
    }
    Some(())
}

fn is_constant(expression: &AnyRExpression) -> bool {
    matches!(
        expression,
        AnyRExpression::AnyRValue(_)
            | AnyRExpression::RNullExpression(_)
            | AnyRExpression::RTrueExpression(_)
            | AnyRExpression::RFalseExpression(_)
    )
}

struct WrittenCharacter {
    position: usize,
    value: Option<char>,
}

fn written_characters(text: &str) -> impl Iterator<Item = WrittenCharacter> + '_ {
    let mut characters = text.char_indices();
    std::iter::from_fn(move || {
        let (position, character) = characters.next()?;
        let value = if character == '\\' {
            let (_, escaped) = characters.next()?;
            matches!(escaped, '"' | '\'' | '`' | '\\').then_some(escaped)
        } else {
            Some(character)
        };
        Some(WrittenCharacter { position, value })
    })
}

fn closing_brace(text: &str) -> Option<usize> {
    let mut depth = 0_usize;
    let mut reads_quotes = !text.starts_with('.');
    let mut open_quote = None;
    let mut characters = written_characters(text).peekable();
    while let Some(WrittenCharacter { position, value }) = characters.next() {
        let Some(character) = value else {
            continue;
        };
        if let Some(quote) = open_quote {
            match character {
                '\\' => {
                    characters.next();
                }
                _ if character == quote => open_quote = None,
                _ => {}
            }
            continue;
        }
        match character {
            '{' => {
                depth += 1;
                if characters.peek().and_then(|next| next.value) != Some('.') {
                    reads_quotes = true;
                }
            }
            '}' if depth == 0 => return Some(position),
            '}' => {
                depth -= 1;
                reads_quotes = false;
            }
            '"' | '\'' | '`' if reads_quotes => open_quote = Some(character),
            _ => {}
        }
    }
    None
}

fn styled_text(written: &str) -> Option<&str> {
    let name = written.strip_prefix('.')?;
    let styled = name.trim_start_matches(|character: char| {
        character.is_alphanumeric() || matches!(character, '-' | '_')
    });
    let is_separated = styled.starts_with(char::is_whitespace)
        || styled.starts_with("\\n")
        || styled.starts_with("\\t");
    (styled.len() < name.len() && is_separated).then_some(styled)
}

fn is_plural(code: &str) -> bool {
    code.starts_with('?')
        && code.chars().all(|character| {
            character.is_alphanumeric()
                || character.is_whitespace()
                || "?/._'\"".contains(character)
        })
}
