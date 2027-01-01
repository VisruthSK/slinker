use super::ast_span;
use super::census::node_name;
use super::declarations::Declarations;
use crate::package::{Atom, BindingName, PackageName};
use crate::syntax::facts::{QuotedName, TextWithBraces};
use air_r_parser::{RParserOptions, parse};
use air_r_syntax::{AnyRExpression, AnyRValue, RNamespaceExpression};
use biome_rowan::AstNode;

pub(super) fn texts_with_braces(
    expressions: &[AnyRExpression],
    declarations: &Declarations,
) -> Vec<TextWithBraces> {
    expressions
        .iter()
        .filter_map(|expression| {
            let AnyRExpression::AnyRValue(AnyRValue::RStringValue(value)) = expression else {
                return None;
            };
            let span = ast_span(expression);
            let text = oak_semantic::literal::string_value(value)?;
            (text.contains('{') && !declarations.is_inert(span.start)).then(|| TextWithBraces {
                text: Atom::from(text),
                span,
            })
        })
        .collect()
}

pub(crate) fn names_in_glue_text(template: &TextWithBraces) -> Vec<QuotedName> {
    let text = template.text.as_str();
    let mut names = Vec::new();
    let mut start = 0;
    while let Some(open) = text[start..].find('{').map(|offset| start + offset) {
        start = open + 1;
        let code = text[open..]
            .match_indices('}')
            .map(|(close, _)| &text[open..=open + close])
            .find_map(names_in_code);
        if let Some((length, found)) = code {
            start = open + length;
            names.extend(found.into_iter().map(|(package, name)| QuotedName {
                package,
                name,
                span: template.span,
            }));
        }
    }
    names
}

type CodeName = (Option<PackageName>, BindingName);

fn names_in_code(code: &str) -> Option<(usize, Vec<CodeName>)> {
    let parsed = parse(code, RParserOptions::default());
    if !parsed.diagnostics().is_empty() {
        return None;
    }
    let names = parsed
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
        .collect();
    Some((code.len(), names))
}
