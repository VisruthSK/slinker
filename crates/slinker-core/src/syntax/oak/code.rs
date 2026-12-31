use super::census::{
    argument_name, identifier_name, node_range, parameter_name, statement_expressions,
};
use crate::package::{Atom, DoubleBits};
use crate::syntax::code::{Code, CodeArgument, CodeCall, CodeParameter, FunctionCode};
use crate::syntax::{SourceId, Span, TextRange};
use air_r_parser::{RParserOptions, parse};
use air_r_syntax::{
    AnyRExpression, AnyRForVariable, AnyRSelector, AnyRValue, RArgumentList, RBinaryExpression,
    RFunctionDefinition, RRoot,
};
use biome_rowan::{AstNode, AstSeparatedList};
use std::sync::Arc;

const PIPE_PLACEHOLDER: &str = "_";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UnreadableCode {
    pub span: TextRange,
}

type Read<T> = Result<T, UnreadableCode>;

pub fn read_code(source: SourceId, text: &str) -> Read<Vec<Code>> {
    let parsed = parse(text, RParserOptions::default());
    let whole = UnreadableCode {
        span: TextRange::new(0, text.len()),
    };
    if parsed.has_errors() {
        return Err(whole);
    }
    let root = RRoot::cast(parsed.syntax()).ok_or(whole)?;
    statement_expressions(&root.statements())
        .map(|expression| read(source, &expression))
        .collect()
}

fn unreadable(node: &impl AstNode<Language = air_r_syntax::RLanguage>) -> UnreadableCode {
    UnreadableCode {
        span: node_range(node),
    }
}

fn read(source: SourceId, expression: &AnyRExpression) -> Read<Code> {
    let missing = || unreadable(expression);
    let part = |part: biome_rowan::SyntaxResult<AnyRExpression>| {
        part.map_err(|_| missing())
            .and_then(|part| read(source, &part))
    };
    let call = |function: &str, parts: Vec<Code>| {
        call_of(
            Code::Name(function.into()),
            parts.into_iter().map(CodeArgument::unnamed).collect(),
            node_range(expression).in_source(source),
        )
    };
    let text = || expression.syntax().text_trimmed().to_string();
    Ok(match expression {
        AnyRExpression::AnyRValue(value) => literal(value).ok_or_else(missing)?,
        AnyRExpression::RNullExpression(_) => Code::Null,
        AnyRExpression::RTrueExpression(_) => Code::Logical(Some(true)),
        AnyRExpression::RFalseExpression(_) => Code::Logical(Some(false)),
        AnyRExpression::RInfExpression(_) => Code::Double(f64::INFINITY.into()),
        AnyRExpression::RNanExpression(_) => Code::Double(f64::NAN.into()),
        AnyRExpression::RNaExpression(_) => match text().as_str() {
            "NA" => Code::Logical(None),
            "NA_integer_" => Code::Integer(None),
            "NA_real_" => Code::Double(DoubleBits::missing()),
            "NA_character_" => Code::Character(None),
            _ => return Err(missing()),
        },
        AnyRExpression::RIdentifier(identifier) => Code::Name(
            identifier_name(identifier)
                .filter(|name| name != PIPE_PLACEHOLDER)
                .ok_or_else(missing)?
                .into(),
        ),
        AnyRExpression::RDots(_) | AnyRExpression::RDotDotI(_) => Code::Name(text().into()),
        AnyRExpression::RBreakExpression(_) => call("break", Vec::new()),
        AnyRExpression::RNextExpression(_) => call("next", Vec::new()),
        AnyRExpression::RParenthesizedExpression(inner) => call("(", vec![part(inner.body())?]),
        AnyRExpression::RBracedStatements(block) => call(
            "{",
            statement_expressions(&block.statements())
                .map(|statement| read(source, &statement))
                .collect::<Read<_>>()?,
        ),
        AnyRExpression::RIfStatement(statement) => {
            let mut parts = vec![part(statement.condition())?, part(statement.consequence())?];
            if let Some(clause) = statement.else_clause() {
                parts.push(part(clause.alternative())?);
            }
            call("if", parts)
        }
        AnyRExpression::RForStatement(statement) => {
            let variable = match statement.variable().map_err(|_| missing())? {
                AnyRForVariable::RIdentifier(identifier) => identifier_name(&identifier),
                AnyRForVariable::RBogusForVariable(_)
                | AnyRForVariable::RDotDotI(_)
                | AnyRForVariable::RDots(_) => None,
            };
            call(
                "for",
                vec![
                    Code::Name(variable.ok_or_else(missing)?.into()),
                    part(statement.sequence())?,
                    part(statement.body())?,
                ],
            )
        }
        AnyRExpression::RWhileStatement(statement) => call(
            "while",
            vec![part(statement.condition())?, part(statement.body())?],
        ),
        AnyRExpression::RRepeatStatement(statement) => {
            call("repeat", vec![part(statement.body())?])
        }
        AnyRExpression::RFunctionDefinition(definition) => {
            Code::Function(Arc::new(function(source, definition)?))
        }
        AnyRExpression::RUnaryExpression(unary) => {
            let operator = unary.operator().map_err(|_| missing())?;
            call(operator.text_trimmed(), vec![part(unary.argument())?])
        }
        AnyRExpression::RBinaryExpression(binary) => binary_call(source, binary)?,
        AnyRExpression::RExtractExpression(extract) => {
            let operator = extract.operator().map_err(|_| missing())?;
            let member = extract.right().ok().and_then(|right| selector(&right));
            call(
                operator.text_trimmed(),
                vec![part(extract.left())?, member.ok_or_else(missing)?],
            )
        }
        AnyRExpression::RNamespaceExpression(access) => {
            let operator = access.operator().map_err(|_| missing())?;
            let side = |side: biome_rowan::SyntaxResult<AnyRSelector>| {
                side.ok()
                    .and_then(|side| selector(&side))
                    .ok_or_else(missing)
            };
            call(
                operator.text_trimmed(),
                vec![side(access.left())?, side(access.right())?],
            )
        }
        AnyRExpression::RCall(called) => {
            let list = called.arguments().map_err(|_| missing())?.items();
            let function = match part(called.function())? {
                Code::Character(Some(name)) => Code::Name(name),
                function => function,
            };
            call_of(
                function,
                call_arguments(source, &list)?,
                node_range(expression).in_source(source),
            )
        }
        AnyRExpression::RSubset(subset) => {
            let list = subset.arguments().map_err(|_| missing())?.items();
            let mut parts = vec![CodeArgument::unnamed(part(subset.function())?)];
            parts.extend(arguments(source, &list)?);
            call_of(
                Code::Name("[".into()),
                parts,
                node_range(expression).in_source(source),
            )
        }
        AnyRExpression::RSubset2(subset) => {
            let list = subset.arguments().map_err(|_| missing())?.items();
            let mut parts = vec![CodeArgument::unnamed(part(subset.function())?)];
            parts.extend(arguments(source, &list)?);
            call_of(
                Code::Name("[[".into()),
                parts,
                node_range(expression).in_source(source),
            )
        }
        AnyRExpression::RBogusExpression(_) => return Err(missing()),
    })
}

fn call_of(function: Code, arguments: Vec<CodeArgument>, span: Span) -> Code {
    Code::Call(Arc::new(CodeCall {
        function,
        arguments,
        span,
    }))
}

fn call_arguments(source: SourceId, list: &RArgumentList) -> Read<Vec<CodeArgument>> {
    let arguments = arguments(source, list)?;
    let holds_nothing =
        matches!(arguments.as_slice(), [only] if only.name.is_none() && only.value.is_none());
    Ok(if holds_nothing { Vec::new() } else { arguments })
}

fn arguments(source: SourceId, list: &RArgumentList) -> Read<Vec<CodeArgument>> {
    let mut arguments = list
        .iter()
        .map(|argument| {
            let argument = argument.map_err(|_| unreadable(list))?;
            let name = match argument.name_clause() {
                Some(clause) => Some(
                    clause
                        .name()
                        .ok()
                        .and_then(|name| argument_name(&name))
                        .ok_or_else(|| unreadable(&argument))?
                        .into(),
                ),
                None => None,
            };
            let value = argument
                .value()
                .map(|value| read(source, &value))
                .transpose()?;
            Ok(CodeArgument { name, value })
        })
        .collect::<Read<Vec<_>>>()?;
    let places = list.separators().count() + 1;
    if arguments.len() < places {
        arguments.resize(
            places,
            CodeArgument {
                name: None,
                value: None,
            },
        );
    }
    Ok(arguments)
}

fn function(source: SourceId, definition: &RFunctionDefinition) -> Read<FunctionCode> {
    let missing = || unreadable(definition);
    let parameters = definition
        .parameters()
        .map_err(|_| missing())?
        .items()
        .iter()
        .map(|parameter| {
            let parameter = parameter.map_err(|_| missing())?;
            let name = parameter
                .name()
                .ok()
                .and_then(|name| parameter_name(&name))
                .ok_or_else(missing)?;
            let default = match parameter.default() {
                Some(default) => Some(read(source, &default.value().map_err(|_| missing())?)?),
                None => None,
            };
            Ok(CodeParameter {
                name: name.into(),
                default,
            })
        })
        .collect::<Read<Vec<_>>>()?;
    Ok(FunctionCode {
        parameters,
        body: read(source, &definition.body().map_err(|_| missing())?)?,
        span: node_range(definition).in_source(source),
    })
}

fn binary_call(source: SourceId, binary: &RBinaryExpression) -> Read<Code> {
    let missing = || unreadable(binary);
    let operator = binary.operator().map_err(|_| missing())?;
    let left = binary.left().map_err(|_| missing())?;
    let right = binary.right().map_err(|_| missing())?;
    let span = node_range(binary).in_source(source);
    let call = |function: &str, first: Code, second: Code| {
        call_of(
            Code::Name(function.into()),
            vec![CodeArgument::unnamed(first), CodeArgument::unnamed(second)],
            span.clone(),
        )
    };
    Ok(match operator.text_trimmed() {
        "|>" => {
            let AnyRExpression::RCall(target) = &right else {
                return Err(missing());
            };
            let list = target.arguments().map_err(|_| missing())?.items();
            let function = read(source, &target.function().map_err(|_| missing())?)?;
            let mut passed = vec![CodeArgument::unnamed(read(source, &left)?)];
            passed.extend(call_arguments(source, &list)?);
            call_of(function, passed, span.clone())
        }
        "->" => call("<-", read(source, &right)?, read(source, &left)?),
        "->>" => call("<<-", read(source, &right)?, read(source, &left)?),
        "**" => call("^", read(source, &left)?, read(source, &right)?),
        operator => call(operator, read(source, &left)?, read(source, &right)?),
    })
}

fn selector(selector: &AnyRSelector) -> Option<Code> {
    match selector {
        AnyRSelector::RIdentifier(identifier) => {
            Some(Code::Name(identifier_name(identifier)?.into()))
        }
        AnyRSelector::RStringValue(value) => Some(Code::Character(Some(
            oak_semantic::literal::string_value(value)?.into(),
        ))),
        AnyRSelector::RDots(node) => Some(Code::Name(atom(node))),
        AnyRSelector::RDotDotI(node) => Some(Code::Name(atom(node))),
        AnyRSelector::RBogusSelector(_) => None,
    }
}

fn atom(node: &impl AstNode<Language = air_r_syntax::RLanguage>) -> Atom {
    node.syntax().text_trimmed().to_string().into()
}

fn literal(value: &AnyRValue) -> Option<Code> {
    let text = value.syntax().text_trimmed().to_string();
    match value {
        AnyRValue::RStringValue(value) => Some(Code::Character(Some(
            oak_semantic::literal::string_value(value)?.into(),
        ))),
        AnyRValue::RIntegerValue(_) => {
            let number = number(text.strip_suffix('L')?)?;
            let integer = number as i32;
            (f64::from(integer) == number && integer != i32::MIN)
                .then_some(Code::Integer(Some(integer)))
        }
        AnyRValue::RDoubleValue(_) => Some(Code::Double(number(&text)?.into())),
        AnyRValue::RComplexValue(_) | AnyRValue::RBogusValue(_) => None,
    }
}

fn number(text: &str) -> Option<f64> {
    match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(digits) => {
            let value = u64::from_str_radix(digits, 16).ok()?;
            (value < 1 << f64::MANTISSA_DIGITS).then_some(value as f64)
        }
        None => text.parse().ok(),
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/syntax/oak/code.rs"]
mod tests;
