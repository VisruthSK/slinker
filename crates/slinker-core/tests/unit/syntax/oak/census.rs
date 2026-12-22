use super::*;
use air_r_parser::{RParserOptions, parse};
use oak_semantic::{NoopImportsResolver, build_index};

fn calls(text: &str) -> Vec<crate::syntax::CallSite> {
    super::super::OakParser
        .parse_binding(crate::syntax::SourceId(0), text)
        .unwrap()
        .expressions
        .into_iter()
        .next()
        .unwrap()
        .calls
}

#[test]
fn trailing_comma_adds_no_argument_but_leading_hole_does() {
    assert_eq!(calls("f(x,)")[0].arguments.len(), 1);
    assert_eq!(calls("f(,)")[0].arguments.len(), 1);
    assert_eq!(calls("f(,x)")[0].arguments.len(), 2);
    assert_eq!(calls("f(x,,y)")[0].arguments.len(), 3);
    assert!(calls("f()")[0].arguments.is_empty());
}

#[test]
fn argument_names_come_from_name_clauses() {
    let call = &calls("f(a = 1, \"b c\" = 2, `d` = 3, NULL = 4, x == y)")[0];
    let names = call
        .arguments
        .iter()
        .map(|argument| argument.name.as_deref())
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        [Some("a"), Some("b c"), Some("d"), Some("NULL"), None]
    );
}

#[test]
fn language_constants_are_not_symbol_arguments() {
    let call = &calls("f(TRUE, NULL, T, ..., \"s\")")[0];
    let values = call
        .arguments
        .iter()
        .map(|argument| argument.value.clone())
        .collect::<Vec<_>>();
    assert_eq!(
        values,
        [
            Some(StaticArg::Logical(true)),
            None,
            Some(StaticArg::Symbol("T".into())),
            Some(StaticArg::Symbol("...".into())),
            Some(StaticArg::String("s".into())),
        ]
    );
}

#[test]
fn regions_are_the_syntax_nodes_not_scanned_text() {
    let text = "f <- function(a, b = 2) {\n  if (a) 1 else 2\n  for (i in b) i\n  \\(z) z\n}\n";
    let parsed = parse(text, RParserOptions::default());
    let root = parsed.tree();
    let index = build_index(&root, NoopImportsResolver);
    let slice = |range: TextRange| &text[range.start..range.end];

    let branch = &if_regions(&root, &index)[0];
    assert_eq!(slice(node_range(&branch.condition)), "a");
    assert_eq!(slice(branch.then_branch), "1");
    assert_eq!(branch.else_branch.map(slice), Some("2"));
}

#[test]
fn replacement_targets_are_calls_on_the_left_of_an_assignment() {
    let text = "names(x) <- v\ny <- names(x)\n";
    let parsed = parse(text, RParserOptions::default());
    let root = parsed.tree();
    let index = build_index(&root, NoopImportsResolver);
    let targets = function_calls(&root, &index)
        .unwrap()
        .iter()
        .map(|call| is_replacement_target(&call.node))
        .collect::<Vec<_>>();
    assert_eq!(targets, [true, false]);
}
