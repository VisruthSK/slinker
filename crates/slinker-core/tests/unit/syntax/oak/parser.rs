use super::*;
use crate::syntax::facts::{NamespaceUseKind, StaticEnvironment};
use std::collections::BTreeMap;

#[test]
fn undecoded_argument_names_block_instead_of_becoming_positional() {
    for body in [
        r#"system.file("pack\xe9ge"='dep')"#,
        r#"attr(x, "whi\xe9ch"='class') <- 'dep'"#,
    ] {
        let result = OakParser.parse_binding(SourceId(0), &format!("f <- function(x) {body}"));
        assert!(result.unwrap_err().contains("argument name"), "{body}");
    }
}

#[test]
fn an_escaped_argument_name_is_decoded() {
    let parsed = parse_source(r#"f <- function() system.file("pack\x61ge"='dep')"#);
    let argument = &parsed.expressions[0].calls[0].arguments[0];
    assert_eq!(argument.name.as_deref(), Some("package"));
}

#[test]
fn a_backtick_name_is_the_symbol_r_reads() {
    for (source, name) in [
        (r"`a\x62`", "ab"),
        (r"`a\`b`", "a`b"),
        (r"`a\\b`", r"a\b"),
        (r"`a\nb`", "a\nb"),
        (r#"`a\"b`"#, "a\"b"),
        (r"`a\'b`", "a'b"),
    ] {
        let parsed = parse_source(&format!("f <- function() {source}"));
        assert_eq!(reference_names(&parsed), [name], "{source}");
    }
    let parsed =
        parse_source(r"f <- function() { `ns\x20alias` <- asNamespace('dep'); `ns alias`$hidden }");
    assert!(parsed.expressions[0].namespace_uses.iter().any(|usage| {
        usage.target == StaticEnvironment::Namespace("dep".into())
            && matches!(&usage.operation, NamespaceUseKind::Read { binding, .. } if *binding == "hidden")
    }));
}

#[test]
fn a_backtick_name_that_depends_on_the_encoding_blocks() {
    for name in [
        r"`\xe9`",
        r"`\u00e9`",
        r"`a\qb`",
        r#""\xe9"::f(1)"#,
        r#"pkg::"\xe9""#,
    ] {
        let result = OakParser.parse_binding(SourceId(0), &format!("f <- function() {name}"));
        assert!(result.is_err(), "{name}");
    }
}

#[test]
fn raw_namespace_selectors_keep_decoded_names_and_the_full_call() {
    let source = r#"f <- function() r"(stats)"::filter()"#;
    let parsed = parse_source(source);
    let reference = &parsed.expressions[0].package_refs[0];
    assert_eq!(reference.package, "stats");
    let call = parsed.expressions[0]
        .calls
        .iter()
        .find(|call| call.callee == "filter")
        .unwrap();
    assert_eq!(call.qualified_package(), Some("stats"));
    assert_eq!(
        &source[call.span.start..call.span.end],
        r#"r"(stats)"::filter()"#
    );
}

#[test]
fn raw_strings_are_literal_values_even_with_code_like_contents() {
    for (source, expected) in [
        (r#"f <- function() get(r"(target)")"#, "target"),
        (
            r###"f <- function() get(r"---(pkg::fake() # not code \\ "quoted")---")"###,
            r#"pkg::fake() # not code \\ "quoted""#,
        ),
    ] {
        let parsed = parse_source(source);
        let calls = &parsed.expressions[0].calls;
        let call = calls.iter().find(|call| call.callee == "get").unwrap();
        assert_eq!(
            call.static_arg(0),
            Some(&StaticArg::String(expected.into()))
        );
        assert!(parsed.expressions[0].package_refs.is_empty());
        assert!(!calls.iter().any(|call| call.callee == "fake"));
    }
}

#[test]
fn declaration_literals_and_callable_names_come_from_nodes() {
    let parsed = parse_source(
        r#"f <- function(name, fun) declare(slinker(name = strings(r"(alpha)", r"---(beta)---"), fun = callables(pkg::`odd name`)))"#,
    );
    assert!(parsed.issues.is_empty(), "{:?}", parsed.issues);
    assert!(parsed.declarations.iter().any(|declaration| {
        matches!(&declaration.domain, DeclaredDomain::Strings(values) if values.iter().map(String::as_str).eq(["alpha", "beta"]))
    }));
    assert!(parsed.declarations.iter().any(|declaration| {
        matches!(&declaration.domain, DeclaredDomain::Callables(values) if values.contains(&DeclaredCallable { package: Some("pkg".into()), name: "odd name".into() }))
    }));
}

#[test]
fn multiline_continuations_and_comments_keep_their_full_syntax() {
    let source =
        "f <- function() { x <-\n helper() +\n other(); x %>%\n finish() # phantom::call()\n }";
    let parsed = parse_source(source);
    let calls = &parsed.expressions[0].calls;
    for name in ["helper", "other", "%>%", "finish"] {
        assert!(calls.iter().any(|call| call.callee == name), "{name}");
    }
    assert!(parsed.expressions[0].package_refs.is_empty());
    let pipe = calls.iter().find(|call| call.callee == "%>%").unwrap();
    assert_eq!(&source[pipe.span.start..pipe.span.end], "x %>%\n finish()");
}

#[test]
fn binary_constant_arguments_are_not_names() {
    let parsed = parse_source("f <- function(x) x + TRUE");
    let call = parsed.expressions[0]
        .calls
        .iter()
        .find(|call| call.callee == "+")
        .unwrap();
    assert_eq!(call.static_arg(1), Some(&StaticArg::Logical(true)));
}

#[test]
fn namespace_queries_only_guard_branches_that_require_their_truth() {
    for condition in [
        "!(requireNamespace('optional'))",
        "isFALSE(requireNamespace('optional'))",
        "requireNamespace('optional') == FALSE",
        "identity(requireNamespace('optional'))",
        "requireNamespace('optional') || flag",
    ] {
        let parsed = parse_source(&format!(
            "f <- function(flag) if ({condition}) optional::run()"
        ));
        let reference = parsed.expressions[0]
            .package_refs
            .iter()
            .find(|reference| reference.package == "optional")
            .expect("namespace reference");
        assert!(
            reference.guards.is_empty(),
            "{condition}: {:?}",
            reference.guards
        );
    }
}

#[test]
fn parenthesized_conjunction_preserves_required_namespace_guards() {
    let parsed = parse_source(
        "f <- function(flag) if ((requireNamespace('optional')) && flag) optional::run()",
    );
    let reference = parsed.expressions[0]
        .package_refs
        .iter()
        .find(|reference| reference.package == "optional")
        .unwrap();
    assert_eq!(
        reference.guards,
        [crate::syntax::PackageGuard::Available("optional".into())]
    );
}
use crate::package::{BindingName, PackageName};
use crate::syntax::{DeclaredCallable, DeclaredDomain};
use oak_semantic::ImportsResolver;

fn parse_source(text: &str) -> ParsedRFile {
    OakParser.parse_binding(SourceId(0), text).unwrap()
}

fn reference_names(parsed: &ParsedRFile) -> Vec<&str> {
    parsed.expressions[0]
        .references
        .iter()
        .map(|reference| reference.name.as_str())
        .collect()
}

#[test]
fn quote_suppresses_ordinary_symbol_uses() {
    let parsed = parse_source("f <- function() quote(foo)");
    assert!(!reference_names(&parsed).contains(&"foo"));
}

#[test]
fn bquote_analyzes_holes_only() {
    let parsed = parse_source("f <- function() bquote(foo + .(bar))");
    let names = reference_names(&parsed);
    assert!(!names.contains(&"foo"));
    assert!(names.contains(&"bar"));
}

#[test]
fn evalq_is_live_code_in_the_calling_frame() {
    assert!(reference_names(&parse_source("f <- function() evalq(helper())")).contains(&"helper"));
}

#[test]
fn callee_shadowed_by_a_non_closure_local_can_reach_the_enclosing_function() {
    let kind = |source| {
        parse_source(source).expressions[0]
            .references
            .iter()
            .find(|reference| reference.name == "path")
            .map(|reference| reference.kind)
    };
    assert_eq!(
        kind("f <- function(path) path(path, 'x')"),
        Some(NameRefKind::MaybeLocal)
    );
    assert_eq!(
        kind("f <- function() { path <- function() 1; path() }"),
        None
    );
}

#[test]
fn dots_elements_are_never_free_names() {
    let parsed = parse_source("f <- function(...) if (!missing(..1)) ..12 else ..x");
    let names = reference_names(&parsed);
    assert!(!names.contains(&"..1"));
    assert!(!names.contains(&"..12"));
    assert!(names.contains(&"..x"));
}

#[test]
fn replacement_call_references_the_replacement_function() {
    let parsed = parse_source("f <- function(x) { substr2(x, 1, 2) <- 'a'; x }");
    let names = reference_names(&parsed);
    assert!(names.contains(&"substr2<-"));
    assert!(!names.contains(&"substr2"));
}

#[test]
fn assigned_value_start_is_the_outer_assignment_value() {
    let source = "`.onLoad` <- function(libname, pkgname) { x <- 1 }";
    let start = parse_source(source).expressions[0]
        .assigned_value_start
        .unwrap();
    assert!(source[start..].starts_with("function(libname"));
    assert_eq!(
        parse_source("f(1)").expressions[0].assigned_value_start,
        None
    );
}

#[test]
fn slinker_declaration_is_an_inert_lexical_contract() {
    let parsed = parse_source(
        "f <- function(x) { print(x); declare(slinker(x = one_of(s3('foo'), s3('bar', 'parent')))) }",
    );
    let names = reference_names(&parsed);
    for inert in ["slinker", "one_of", "s3"] {
        assert!(!names.contains(&inert), "{inert}");
    }
    assert!(
        parsed.expressions[0]
            .calls
            .iter()
            .all(|call| !["slinker", "s3", "one_of"].contains(&call.callee.as_str()))
    );
    let [declaration] = parsed.declarations.as_slice() else {
        panic!("{:?}", parsed.declarations);
    };
    assert_eq!(declaration.binding.name, "x");
    assert_eq!(
        declaration.domain,
        DeclaredDomain::Classes(vec![
            vec!["foo".into()],
            vec!["bar".into(), "parent".into()]
        ])
    );
    let print = parsed.expressions[0]
        .calls
        .iter()
        .find(|call| call.callee == "print")
        .unwrap();
    assert_eq!(
        parsed.class_domain_for(print.arg_binding(0).unwrap(), print.scope),
        Some(vec![
            vec!["foo".into()],
            vec!["bar".into(), "parent".into()]
        ])
    );
}

#[test]
fn string_declarations_narrow_and_never_mix_with_classes() {
    let parsed = parse_source(
        "f <- function(name) { declare(slinker(name = strings('alpha', 'beta'))); g <- function() { declare(slinker(name = strings('beta', 'gamma'))); print(name) } }",
    );
    assert!(parsed.issues.is_empty(), "{:?}", parsed.issues);
    let print = parsed.expressions[0]
        .calls
        .iter()
        .find(|call| call.callee == "print")
        .unwrap();
    let binding = print.arg_binding(0).unwrap();
    assert_eq!(
        parsed.string_domain_for(binding, print.scope),
        Some(["beta".to_owned()].into_iter().collect())
    );
    assert_eq!(parsed.class_domain_for(binding, print.scope), None);
    assert!(names_inert(&parsed, "strings"));

    let mixed = parse_source(
        "f <- function(x) { declare(slinker(x = strings('a'))); declare(slinker(x = s3('foo'))) }",
    );
    assert_eq!(mixed.declarations.len(), 1);
    assert!(
        mixed
            .issues
            .iter()
            .any(|issue| issue.kind == SemanticIssueKind::InvalidDeclaration)
    );
    for malformed in [
        "f <- function(x) declare(slinker(x = strings()))",
        "f <- function(x) declare(slinker(x = strings(y)))",
        "f <- function(x) declare(slinker(x = one_of(strings('a'))))",
    ] {
        let parsed = parse_source(malformed);
        assert!(parsed.declarations.is_empty(), "{malformed}");
        assert!(
            parsed
                .issues
                .iter()
                .any(|issue| issue.kind == SemanticIssueKind::InvalidDeclaration),
            "{malformed}"
        );
    }
}

#[test]
fn callable_declarations_name_exact_functions() {
    let parsed = parse_source(
        "f <- function(fun) { declare(slinker(fun = callables(pkg::g, pkg:::h, local_fn))); print(fun) }",
    );
    assert!(parsed.issues.is_empty(), "{:?}", parsed.issues);
    let print = parsed.expressions[0]
        .calls
        .iter()
        .find(|call| call.callee == "print")
        .unwrap();
    let callable = |package: Option<&str>, name: &str| DeclaredCallable {
        package: package.map(PackageName::from),
        name: BindingName::from(name),
    };
    assert_eq!(
        parsed.callable_domain_for(print.arg_binding(0).unwrap(), print.scope),
        Some(
            [
                callable(Some("pkg"), "g"),
                callable(Some("pkg"), "h"),
                callable(None, "local_fn"),
            ]
            .into_iter()
            .collect()
        )
    );
    assert!(names_inert(&parsed, "callables"));
    for malformed in [
        "f <- function(x) declare(slinker(x = callables()))",
        "f <- function(x) declare(slinker(x = callables('g')))",
        "f <- function(x) declare(slinker(x = callables(g(1))))",
    ] {
        let parsed = parse_source(malformed);
        assert!(parsed.declarations.is_empty(), "{malformed}");
    }
}

fn names_inert(parsed: &ParsedRFile, name: &str) -> bool {
    !reference_names(parsed).contains(&name)
        && parsed.expressions[0]
            .calls
            .iter()
            .all(|call| call.callee != name)
}

#[test]
fn nested_declaration_narrows_the_captured_binding() {
    let parsed = parse_source(
        "f <- function(x) { declare(slinker(x = one_of(s3('foo'), s3('bar')))); g <- function() { declare(slinker(x = s3('foo'))); print(x) } }",
    );
    let print = parsed.expressions[0]
        .calls
        .iter()
        .find(|call| call.callee == "print")
        .unwrap();
    assert_eq!(
        parsed.class_domain_for(print.arg_binding(0).unwrap(), print.scope),
        Some(vec![vec!["foo".into()]])
    );
}

#[test]
fn shadowed_or_malformed_declarations_are_not_contracts() {
    let shadowed = parse_source(
        "f <- function(x) { declare <- function(...) NULL; declare(slinker(x = s3('foo'))) }",
    );
    assert!(shadowed.declarations.is_empty());
    let malformed = parse_source("f <- function(x) declare(slinker(x = s3(klass)))");
    assert!(malformed.declarations.is_empty());
    assert!(
        malformed
            .issues
            .iter()
            .any(|issue| issue.kind == SemanticIssueKind::InvalidDeclaration)
    );
}

#[test]
fn custom_infix_operator_is_a_name_reference() {
    let parsed = parse_source("f <- function(a, b) a %R% (b %in% a)");
    let names = reference_names(&parsed);
    assert!(names.contains(&"%R%"));
    assert!(names.contains(&"%in%"));
}

#[test]
fn data_masked_names_may_be_columns() {
    let parsed = parse_source("f <- function(d) with(d, middle + helper(x))");
    let kinds = parsed.expressions[0]
        .references
        .iter()
        .map(|reference| (reference.name.as_str(), reference.kind))
        .collect::<Vec<_>>();
    assert!(kinds.contains(&("middle", NameRefKind::MaybeLocal)));
    assert!(kinds.contains(&("helper", NameRefKind::MaybeLocal)));
}

#[test]
fn method_name_does_not_prove_dispatch_only_callers() {
    let parsed = parse_source("Ops.poly <- function(e1, e2) switch(.Generic, `+` = .Class)");
    let names = reference_names(&parsed);
    assert!(names.contains(&".Generic"));
    assert!(names.contains(&".Class"));
}

#[test]
fn quotation_evaluated_elsewhere_stays_inert() {
    let parsed = parse_source("f <- function(env) eval(quote(helper()), env)");
    assert!(!reference_names(&parsed).contains(&"helper"));
}

#[test]
fn shadowed_bquote_does_not_receive_base_effects() {
    let context = OakParseContext::new(BTreeSet::from(["bquote".into()]));
    let parsed = OakParser
        .parse_binding_with_context(
            SourceId(0),
            "f <- function() bquote(foo + .(bar))",
            &context,
        )
        .unwrap();
    assert!(reference_names(&parsed).contains(&"foo"));
}

#[test]
fn qualified_base_bquote_receives_base_effects() {
    let parsed = parse_source("f <- function() base::bquote(foo + .(bar))");
    let names = reference_names(&parsed);
    assert!(!names.contains(&"foo"));
    assert!(names.contains(&"bar"));
}

#[test]
fn conditional_local_read_keeps_external_fallthrough_distinct() {
    let parsed = parse_source("f <- function(flag) { if (flag) x <- 1; x }");
    let reference = parsed.expressions[0]
        .references
        .iter()
        .find(|reference| reference.name == "x")
        .unwrap();
    assert_eq!(reference.kind, NameRefKind::ConditionalFallthrough);
}

#[test]
fn local_parameter_never_becomes_external_reference() {
    let parsed = parse_source("f <- function(x) x");
    assert!(!reference_names(&parsed).contains(&"x"));
}

#[test]
fn superassigned_value_is_a_dependency_only_when_free() {
    let values = |text| {
        parse_source(text).expressions[0]
            .effects
            .iter()
            .map(|effect| (effect.kind, effect.value_symbol.clone()))
            .collect::<Vec<_>>()
    };

    let local = values("set <- function(x) value <<- x");
    let free = values("set <- function() value <<- other");

    assert!(!local.is_empty() && !free.is_empty());
    assert!(
        local
            .iter()
            .all(|effect| *effect == (SyntaxEffectKind::SuperAssignment, None))
    );
    assert!(free.iter().all(|effect| {
        *effect
            == (
                SyntaxEffectKind::SuperAssignment,
                Some(crate::package::Atom::from("other")),
            )
    }));
}

#[test]
fn quoted_namespace_access_is_inert() {
    let parsed = parse_source("f <- function() quote(foo::bar)");
    assert!(parsed.expressions[0].package_refs.is_empty());
}

#[test]
fn evaluated_namespace_access_is_recorded() {
    let parsed = parse_source("f <- function() foo::bar()");
    assert!(
        parsed.expressions[0]
            .package_refs
            .iter()
            .any(|reference| reference.package == "foo" && reference.symbol == "bar")
    );
}

#[test]
fn quoted_system_file_is_inert() {
    let parsed = parse_source("f <- function() quote(system.file('data', package = 'foo'))");
    assert!(parsed.expressions[0].resource_refs.is_empty());
}

#[test]
fn imported_bquote_does_not_receive_base_effects() {
    let mut context = OakParseContext::default();
    context.add_import_from("bquote", "fake", "bquote");
    let parsed = OakParser
        .parse_binding_with_context(
            SourceId(0),
            "f <- function() bquote(foo + .(bar))",
            &context,
        )
        .unwrap();
    assert!(reference_names(&parsed).contains(&"foo"));
}

#[test]
fn substitute_quotes_expression_but_evaluates_environment_argument() {
    let parsed = parse_source(
        "f <- function() substitute(quoted_symbol + other_quoted, external_environment)",
    );
    let names = reference_names(&parsed);
    assert!(!names.contains(&"quoted_symbol"));
    assert!(!names.contains(&"other_quoted"));
    assert!(names.contains(&"external_environment"));
}

#[test]
fn attached_search_path_does_not_claim_bare_effect_identity() {
    let context = OakParseContext::default();
    let mut resolver = SlinkerImportsResolver { context: &context };
    assert!(
        resolver
            .resolve_effects("quote", &["some_attached_package".to_owned()])
            .is_none()
    );
}

#[test]
fn definite_local_assignment_never_becomes_external_reference() {
    let parsed = parse_source("f <- function() { x <- 1; x }");
    assert!(!reference_names(&parsed).contains(&"x"));
}

#[test]
fn repeated_predicate_keeps_the_namespace_fallback() {
    let parsed = parse_source(
        "f <- function(alternative) { if (!is.null(alternative)) { tvalue <- 1 }; if (!is.null(alternative)) tvalue }",
    );
    assert!(reference_names(&parsed).contains(&"tvalue"));
}

#[test]
fn repeated_comparisons_keep_all_namespace_fallbacks() {
    let parsed = parse_source(
        r#"f <- function(alternative, prob2) {
            if (alternative == "less") {
                rr <- 1
            } else if (alternative == "greater") {
                rr <- 2
            } else if (alternative == "two.sided") {
                lowerrr <- 3
                upperrr <- 4
            } else {
                stop("bad alternative")
            }
            if (!is.null(prob2)) {
                if (alternative == "less") rr
                else if (alternative == "greater") rr
                else if (alternative == "two.sided") lowerrr + upperrr
            }
        }"#,
    );
    let names = reference_names(&parsed);
    assert!(names.contains(&"rr"));
    assert!(names.contains(&"lowerrr"));
    assert!(names.contains(&"upperrr"));
}

#[test]
fn impure_repeated_predicate_does_not_prove_local_binding() {
    let parsed = parse_source("f <- function() { if (predicate()) x <- 1; if (predicate()) x }");
    let reference = parsed.expressions[0]
        .references
        .iter()
        .find(|reference| reference.name == "x")
        .expect("impure repeated predicate must retain fallthrough");
    assert_eq!(reference.kind, NameRefKind::ConditionalFallthrough);
}

#[test]
fn rebound_predicate_symbol_does_not_prove_local_binding() {
    let parsed =
        parse_source("f <- function(flag) { if (flag) x <- 1; flag <- !flag; if (flag) x }");
    let reference = parsed.expressions[0]
        .references
        .iter()
        .find(|reference| reference.name == "x")
        .expect("rebinding predicate input must retain fallthrough");
    assert_eq!(reference.kind, NameRefKind::ConditionalFallthrough);
}

#[test]
fn rebinding_a_backticked_condition_input_preserves_fallthrough() {
    let parsed = parse_source(
        "f <- function(`some name`) { if (!is.null(`some name`)) x <- 1; `some name` <- 1; if (!is.null(`some name`)) x }",
    );
    assert!(reference_names(&parsed).contains(&"x"));
}

#[test]
fn broader_later_guard_does_not_hide_real_fallthrough() {
    let parsed = parse_source(
        r#"f <- function(alternative) {
            if (!is.null(alternative)) {
                if (alternative == "less") pvalue <- 1
                else if (alternative == "greater") pvalue <- 2
                else if (alternative == "two.sided") pvalue <- 3
            }
            if (!is.null(alternative)) pvalue
        }"#,
    );
    let reference = parsed.expressions[0]
        .references
        .iter()
        .find(|reference| reference.name == "pvalue")
        .expect("invalid alternative must retain fallthrough");
    assert_eq!(reference.kind, NameRefKind::ConditionalFallthrough);
}

#[test]
fn exhaustive_dispatch_ending_in_stop_binds_every_remaining_path() {
    let parsed = parse_source(
        r#"f <- function(direction) {
            if (direction == "below") showprob <- 1
            else if (direction == "above") showprob <- 2
            else if (direction == "between") showprob <- 3
            else if (direction == "outside") showprob <- 4
            else stop("bad direction")
            showprob
        }"#,
    );
    assert!(!reference_names(&parsed).contains(&"showprob"));
}

#[test]
fn helper_calls_do_not_prove_local_binding() {
    let context = OakParseContext::default();
    let parsed = OakParser
        .parse_binding_with_context(
            SourceId(0),
            r#"f <- function(direction) {
                if (direction == "below") showprob <- 1
                else if (direction == "above") showprob <- 2
                else .die()
                showprob
            }"#,
            &context,
        )
        .unwrap();
    assert!(reference_names(&parsed).contains(&"showprob"));
}

#[test]
fn missing_final_else_keeps_real_fallthrough() {
    let parsed = parse_source(
        r#"f <- function(direction) {
            if (direction == "below") showprob <- 1
            else if (direction == "above") showprob <- 2
            showprob
        }"#,
    );
    let reference = parsed.expressions[0]
        .references
        .iter()
        .find(|reference| reference.name == "showprob")
        .expect("unhandled direction must remain a fallthrough");
    assert_eq!(reference.kind, NameRefKind::ConditionalFallthrough);
}

#[test]
fn zero_iteration_loop_keeps_real_fallthrough() {
    let parsed = parse_source("f <- function(xs) { for (i in seq_along(xs)) sephat <- i; sephat }");
    let reference = parsed.expressions[0]
        .references
        .iter()
        .find(|reference| reference.name == "sephat")
        .expect("zero-iteration loop must retain fallthrough");
    assert_eq!(reference.kind, NameRefKind::ConditionalFallthrough);
}

#[test]
fn an_assignment_that_may_not_run_keeps_the_namespace_fallback() {
    for skipped in [
        "while (FALSE) helper <- identity",
        "repeat { break; helper <- identity }",
        "FALSE && { helper <- identity }",
        "ignore(helper <- identity)",
        "switch('other', chosen = helper <- identity)",
    ] {
        let parsed = parse_source(&format!("f <- function(ignore) {{ {skipped}; helper(1) }}"));
        let call = parsed.expressions[0]
            .calls
            .iter()
            .find(|call| call.callee == "helper")
            .unwrap();
        assert_eq!(
            call.callee_kind,
            CalleeKind::ConditionalFallthrough,
            "{skipped}"
        );
    }
}

#[test]
fn only_a_base_call_that_leaves_the_function_ends_a_path() {
    let kind = |body: &str| {
        let parsed = parse_source(&format!(
            "f <- function(flag, other) {{ {body}; x('local') }}"
        ));
        parsed.expressions[0]
            .calls
            .iter()
            .find(|call| call.callee == "x")
            .unwrap()
            .callee_kind
    };
    for ends in [
        "if (flag) x <- identity else stop('no')",
        "if (flag) x <- identity else return('left')",
        "if (flag) return('left') else x <- identity",
        "if (flag) x <- identity else base::stop('no')",
        "if (flag) x <- identity else { if (other) stop('a') else return('left') }",
    ] {
        assert_eq!(kind(ends), CalleeKind::DefinitelyLexical, "{ends}");
    }
    for continues in [
        "tryCatch(if (flag) x <- identity else stop('no'), error = function(e) NULL)",
        "evalq(if (flag) x <- identity else return('left'))",
        "local(if (flag) return('left')); if (flag) x <- identity",
        "stop <- function(...) NULL; if (flag) x <- identity else stop('no')",
        "if (other) stop <- function(...) NULL; if (flag) x <- identity else stop('no')",
        "ignore <- function(value) NULL; if (flag) x <- identity else ignore(stop('no'))",
        "if (flag) x <- identity else function() stop('no')",
        "for (i in 1) { if (flag) x <- identity else break }",
    ] {
        assert_eq!(
            kind(continues),
            CalleeKind::ConditionalFallthrough,
            "{continues}"
        );
    }
}

#[test]
fn an_abbreviated_environment_argument_is_not_a_local_binding() {
    for (body, expected) in [
        ("assign('x', identity)", CalleeKind::DefinitelyLexical),
        ("assign(val = identity, 'x')", CalleeKind::DefinitelyLexical),
        (
            "assign('x', identity, env = other)",
            CalleeKind::DefinitelyExternal,
        ),
        (
            "delayedAssign('x', identity, assign = other)",
            CalleeKind::DefinitelyExternal,
        ),
    ] {
        let parsed = parse_source(&format!("f <- function(other) {{ {body}; x('local') }}"));
        let call = parsed.expressions[0]
            .calls
            .iter()
            .find(|call| call.callee == "x")
            .unwrap();
        assert_eq!(call.callee_kind, expected, "{body}");
    }
}

#[test]
fn string_literals_have_the_value_r_gives_them() {
    let value = |literal: &str| {
        let parsed = parse_source(&format!("f <- function() g(\"{literal}\")"));
        let call = parsed.expressions[0]
            .calls
            .iter()
            .find(|call| call.callee == "g")
            .unwrap();
        match &call.arguments[0].value {
            Some(StaticArg::String(value)) => Some(value.to_string()),
            _ => None,
        }
    };
    for (literal, expected) in [
        (r"\x41", "A"),
        (r"\x4g", "\u{4}g"),
        (r"\101", "A"),
        (r"\18", "\u{1}8"),
        (r"\u00e9", "é"),
        (r"\u{e9}", "é"),
        (r"\ue9z", "éz"),
        (r"\U0001F600", "😀"),
        (r"\U{1F600}", "😀"),
        (r"\`\ \n", "` \n"),
    ] {
        assert_eq!(value(literal).as_deref(), Some(expected), "{literal}");
    }
    for unknown in [
        r"\xe9",
        r"\351",
        r"\400",
        r"\0",
        r"\x00",
        r"\u{1F600}",
        r"\uD800",
        r"\x41\u00e9",
        r"\U00110000",
        r"\U{0001F6001}",
    ] {
        assert_eq!(value(unknown), None, "{unknown}");
    }
}

#[test]
fn an_escaped_name_binds_the_name_it_denotes() {
    for body in [r#""\x78" <- identity"#, r#"assign("\x78", identity)"#] {
        let parsed = parse_source(&format!("f <- function() {{ {body}; x('local') }}"));
        let call = parsed.expressions[0]
            .calls
            .iter()
            .find(|call| call.callee == "x")
            .unwrap();
        assert_eq!(call.callee_kind, CalleeKind::DefinitelyLexical, "{body}");
    }
}

#[test]
fn a_masked_argument_may_read_a_name_from_the_data() {
    for (body, masked) in [
        ("with(d, a)", true),
        ("with(expr = a, data = d)", true),
        ("within(d, a)", true),
        ("subset(d, a)", true),
        ("subset(subset = a, x = d)", true),
        ("transform(d, b = a)", true),
        ("{ with <- function(x, y) y; with(d, a) }", false),
    ] {
        let parsed = parse_source(&format!("f <- function() {body}"));
        let kind = |name: &str| {
            parsed.expressions[0]
                .references
                .iter()
                .find(|reference| reference.name == name)
                .map(|reference| reference.kind)
        };
        let expected = if masked {
            NameRefKind::MaybeLocal
        } else {
            NameRefKind::External
        };
        assert_eq!(kind("a"), Some(expected), "{body}");
        assert_eq!(kind("d"), Some(NameRefKind::External), "{body}");
    }
}

#[test]
fn an_assignment_target_calls_only_what_r_calls() {
    for (body, expected) in [
        ("fa(x) <- 1", &["fa<-"][..]),
        ("fa(x) = 1", &["fa<-"]),
        ("1 -> fa(x)", &["fa<-"]),
        ("'fa'(x) <- 1", &["fa<-"]),
        ("fa(fb(x)) <- 1", &["fa<-", "fb", "fb<-"]),
        ("fa(x)[1] <- 1", &["[<-", "fa", "fa<-"]),
        ("x$a[1] <- 1", &["$", "$<-", "[<-"]),
        ("pkg::fa(x) <- 1", &["fa<-"]),
        ("pkg::fa(x)[1] <- 1", &["[<-", "fa", "fa<-"]),
    ] {
        let parsed = parse_source(&format!("f <- function(x) {{ {body} }}"));
        let calls = parsed.expressions[0]
            .calls
            .iter()
            .map(|call| call.callee.to_string())
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(
            calls.iter().map(String::as_str).collect::<Vec<_>>(),
            expected,
            "{body}"
        );
    }
    let parsed = parse_source("f <- function(x) pkg::fa(x)[1] <- 1");
    let symbols = parsed.expressions[0]
        .package_refs
        .iter()
        .map(|reference| reference.symbol.to_string())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(symbols, ["fa".to_owned(), "fa<-".to_owned()].into());
}

#[test]
fn syntax_calls_follow_the_binding_of_their_function() {
    use CalleeKind::{ConditionalFallthrough, DefinitelyExternal, DefinitelyLexical};
    for (body, callee, expected) in [
        ("quote(x + 1)", "+", None),
        ("substitute(x + 1)", "+", None),
        ("bquote(x + .(x + 1))", "+", Some(DefinitelyExternal)),
        (
            "`+` <- function(a, b) 0; x + 1",
            "+",
            Some(DefinitelyLexical),
        ),
        (
            "if (flag) `+` <- function(a, b) 0; x + 1",
            "+",
            Some(ConditionalFallthrough),
        ),
        (
            "x + 1; `+` <- function(a, b) 0",
            "+",
            Some(DefinitelyExternal),
        ),
        (
            "`[<-` <- function(x, i, value) x; x[1] <- 2",
            "[<-",
            Some(DefinitelyLexical),
        ),
        ("names(x)[1] <- 'b'", "names<-", Some(DefinitelyExternal)),
        ("~x", "~", Some(DefinitelyExternal)),
    ] {
        let parsed = parse_source(&format!("f <- function(flag, x) {{ {body} }}"));
        let kinds = parsed.expressions[0]
            .calls
            .iter()
            .filter(|call| call.callee == callee)
            .map(|call| call.callee_kind)
            .collect::<Vec<_>>();
        assert_eq!(kinds, expected.into_iter().collect::<Vec<_>>(), "{body}");
    }
}

#[test]
fn a_string_in_callee_position_names_the_function() {
    let parsed = parse_source("f <- function(x) \"g\"(x)");
    assert_eq!(parsed.expressions[0].calls[0].callee, "g");
    assert_eq!(reference_names(&parsed), ["g"]);
    let parsed = parse_source("f <- function(x) { g <- function(y) y; \"g\"(x) }");
    assert!(reference_names(&parsed).is_empty());
}

#[test]
fn helper_formal_does_not_discharge_fallthrough() {
    let context = OakParseContext::default();
    let parsed = OakParser
        .parse_binding_with_context(
            SourceId(0),
            "f <- function(flag, .die) { if (flag) x <- 1 else .die(); x }",
            &context,
        )
        .unwrap();
    let reference = parsed.expressions[0]
        .references
        .iter()
        .find(|reference| reference.name == "x")
        .expect("shadowed helper may return, so x must still fall through");
    assert_eq!(reference.kind, NameRefKind::ConditionalFallthrough);
}

#[test]
fn locally_shadowed_stop_does_not_discharge_fallthrough() {
    let parsed = parse_source(
        "f <- function(flag, stop) { if (flag) x <- 1 else stop('not base stop'); x }",
    );
    assert!(reference_names(&parsed).contains(&"x"));
}

#[test]
fn later_formal_is_bound_in_earlier_default() {
    let parsed = parse_source("f <- function(x = y, y = 1) x");
    assert!(!reference_names(&parsed).contains(&"y"));
}

#[test]
fn missing_later_formal_is_still_bound_in_default_environment() {
    let parsed = parse_source("f <- function(x = y, y) x");
    assert!(!reference_names(&parsed).contains(&"y"));
}

#[test]
fn self_referential_default_is_not_global_fallthrough() {
    let parsed = parse_source("f <- function(x = x) x");
    assert!(!reference_names(&parsed).contains(&"x"));
}

#[test]
fn for_variable_is_definitely_bound_inside_body() {
    let parsed = parse_source("f <- function(xs) { for (x in xs) print(x) }");
    assert!(!reference_names(&parsed).contains(&"x"));
}

#[test]
fn for_variable_is_bound_after_zero_iterations() {
    let parsed = parse_source("f <- function(xs) { for (x in xs) {}; print(x) }");
    assert!(!reference_names(&parsed).contains(&"x"));
}

#[test]
fn preexisting_binding_keeps_post_for_use_bound() {
    let parsed = parse_source("f <- function(xs) { x <- 0; for (x in xs) {}; print(x) }");
    assert!(!reference_names(&parsed).contains(&"x"));
}

#[test]
fn nested_for_variables_are_bound_across_next_paths() {
    let parsed = parse_source(
        "f <- function(xs, ys, flag) { for (x in xs) { for (y in ys) { if (flag) next; print(x + y) } } }",
    );
    let names = reference_names(&parsed);
    assert!(!names.contains(&"x"));
    assert!(!names.contains(&"y"));
}

#[test]
fn captured_activation_superassignment_is_resolved() {
    let parsed = parse_source("outer <- function() { x <- 1; function() { x <<- x + 1 } }");
    let effect = parsed.expressions[0]
        .effects
        .iter()
        .find(|effect| effect.target.as_deref() == Some("x"))
        .expect("superassignment effect");
    assert!(effect.target_enclosing_local);
}

#[test]
fn conditional_outer_assignment_does_not_fake_capture() {
    let parsed = parse_source("outer <- function(flag) { if (flag) x <- 1; function() x <<- 2 }");
    let effect = parsed.expressions[0]
        .effects
        .iter()
        .find(|effect| effect.target.as_deref() == Some("x"))
        .expect("superassignment effect");
    assert!(!effect.target_enclosing_local);
}

#[test]
fn superassignment_needs_a_binding_that_exists_when_the_closure_runs() {
    let established = |body: &str| {
        let parsed = parse_source(&format!("outer <- function() {{ {body} }}"));
        let effects = &parsed.expressions[0].effects;
        assert_eq!(effects.len(), 1, "{body}");
        effects[0].target_enclosing_local
    };
    for body in [
        "while (FALSE) x <- 1; function() x <<- 2",
        "FALSE && (x <- 1); function() x <<- 2",
        "repeat { break; x <- 1 }; function() x <<- x + 1",
        "g <- function() x <<- 2; g(); x <- 1; g()",
    ] {
        assert!(!established(body), "{body}");
    }
    for body in [
        "x <- 1; function() x <<- 2",
        "if (runif(1) > 0) x <- 1 else x <- 2; function() x <<- x + 1",
    ] {
        assert!(established(body), "{body}");
    }
}

#[test]
fn uncaptured_superassignment_remains_unresolved() {
    let parsed = parse_source("outer <- function() { function() x <<- 1 }");
    let effect = parsed.expressions[0]
        .effects
        .iter()
        .find(|effect| effect.target.as_deref() == Some("x"))
        .expect("superassignment effect");
    assert!(!effect.target_enclosing_local);
}

#[test]
fn current_function_local_does_not_satisfy_superassignment() {
    let parsed = parse_source("outer <- function() { x <- 1; x <<- 2 }");
    let effect = parsed.expressions[0]
        .effects
        .iter()
        .find(|effect| effect.target.as_deref() == Some("x"))
        .expect("superassignment effect");
    assert!(!effect.target_enclosing_local);
}

#[test]
fn current_function_parameter_does_not_satisfy_superassignment() {
    let parsed = parse_source("outer <- function(x) { x <<- 2 }");
    let effect = parsed.expressions[0]
        .effects
        .iter()
        .find(|effect| effect.target.as_deref() == Some("x"))
        .expect("superassignment effect");
    assert!(!effect.target_enclosing_local);
}

#[test]
fn enclosing_function_parameter_satisfies_superassignment() {
    let parsed = parse_source("outer <- function(x) { function() x <<- 2 }");
    let effect = parsed.expressions[0]
        .effects
        .iter()
        .find(|effect| effect.target.as_deref() == Some("x"))
        .expect("superassignment effect");
    assert!(effect.target_enclosing_local);
}

#[test]
fn sibling_function_binding_does_not_satisfy_superassignment() {
    let parsed = parse_source(
        "outer <- function() { sibling <- function() { x <- 1 }; function() x <<- 2 }",
    );
    let effect = parsed.expressions[0]
        .effects
        .iter()
        .find(|effect| effect.target.as_deref() == Some("x"))
        .expect("superassignment effect");
    assert!(!effect.target_enclosing_local);
}

#[test]
fn dominating_branch_binding_satisfies_nested_superassignment() {
    let parsed =
        parse_source("outer <- function(flag) { if (flag) { x <- 1; function() x <<- 2 } }");
    let effect = parsed.expressions[0]
        .effects
        .iter()
        .find(|effect| effect.target.as_deref() == Some("x"))
        .expect("superassignment effect");
    assert!(effect.target_enclosing_local);
}

#[test]
fn assignment_dominates_later_use_inside_same_branch() {
    let parsed =
        parse_source("f <- function(flag) { if (flag) { helper <- function() 1; helper() } }");
    assert!(!reference_names(&parsed).contains(&"helper"));
}

#[test]
fn branch_assignment_does_not_dominate_use_after_branch() {
    let parsed = parse_source("f <- function(flag) { if (flag) helper <- function() 1; helper() }");
    assert!(reference_names(&parsed).contains(&"helper"));
}

#[test]
fn local_recursive_closure_sees_its_completed_binding() {
    let parsed = parse_source(
        "f <- function(flag) { if (flag) { recurse <- function(x) if (x) recurse(FALSE); recurse(TRUE) } }",
    );
    assert!(!reference_names(&parsed).contains(&"recurse"));
}

#[test]
fn repeated_boolean_guards_do_not_prove_assignment() {
    let parsed = parse_source(
        "f <- function(enabled, choose_first) { if (enabled) { if (choose_first) value <- 1 else value <- 2 }; if (enabled) print(value) }",
    );
    assert!(reference_names(&parsed).contains(&"value"));
}

#[test]
fn boolean_alias_does_not_correlate_compound_null_guard() {
    let parsed = parse_source(
        "f <- function(obj) { present <- !is.null(obj$field); if (!is.null(obj$field)) value <- 1; if (present) print(value) }",
    );
    assert!(reference_names(&parsed).contains(&"value"));
}

#[test]
fn captured_condition_does_not_prove_assignment() {
    let parsed = parse_source(
        "f <- function(enabled, choose_first) { if (enabled) { if (choose_first) callback <- function() 1 else callback <- function() 2 }; invoke <- function() { if (enabled) callback() }; invoke() }",
    );
    assert!(reference_names(&parsed).contains(&"callback"));
}

#[test]
fn captured_outer_guard_keeps_the_namespace_fallback() {
    let parsed = parse_source(
        "f <- function(deep, choose_first) { if (deep) { if (choose_first) callback <- function() 1 else callback <- function() 2 }; invoke <- function() { if (deep) callback() }; invoke() }",
    );
    assert!(reference_names(&parsed).contains(&"callback"));
}

#[test]
fn captured_compound_guard_keeps_the_namespace_fallback() {
    let parsed = parse_source(
        "f <- function(deep, has_private, candidate) { if (deep) { if (has_private && is.function(candidate)) callback <- candidate else callback <- function() 2 }; invoke <- function() { if (deep) mapply(callback, 1) }; invoke() }",
    );
    assert!(reference_names(&parsed).contains(&"callback"));
}

#[test]
fn mutated_guard_does_not_validate_captured_conditional_binding() {
    let parsed = parse_source(
        "f <- function(enabled) { if (enabled) callback <- function() 1; invoke <- function() { if (enabled) callback() }; enabled <- !enabled; invoke() }",
    );
    assert!(reference_names(&parsed).contains(&"callback"));
}

#[test]
fn uninterpreted_calls_keep_the_captured_namespace_fallback() {
    let parsed = parse_source(
        "f <- function(enabled) { if (enabled) callback <- function() 1; shadow <- function() enabled <- FALSE; invoke <- function() { if (enabled) callback() }; invoke() }",
    );
    assert!(reference_names(&parsed).contains(&"callback"));
}

#[test]
fn membership_guards_do_not_prove_exhaustive_dispatch() {
    let parsed = parse_source(
        r#"f <- function(which, function_value) {
            if (is.null(which) || !(which %in% c("public", "private", "active"))) stop("bad")
            if (which == "public") group <- "public_methods"
            else if (which == "private") group <- "private_methods"
            else if (which == "active") {
                if (function_value) group <- "active" else stop("bad")
            }
            print(group)
        }"#,
    );
    assert!(reference_names(&parsed).contains(&"group"));
}

#[test]
fn membership_guards_do_not_prove_value_assignment() {
    let parsed = parse_source(
        r#"f <- function(which, value) {
            if (is.null(which) || !(which %in% c("public", "private", "active"))) stop("bad")
            if (which == "public") {
                group <- if (is.function(value)) "public_methods" else "public_fields"
            } else if (which == "private") {
                group <- if (is.function(value)) "private_methods" else "private_fields"
            } else if (which == "active") {
                if (is.function(value)) group <- "active" else stop("bad")
            }
            print(group)
        }"#,
    );
    assert!(reference_names(&parsed).contains(&"group"));
}

#[test]
fn three_level_capture_resolves_outer_activation_binding() {
    let parsed = parse_source(
        "a <- function() { x <- 1; b <- function() { c <- function() x <<- 2; c }; b() }",
    );
    let effect = parsed.expressions[0]
        .effects
        .iter()
        .find(|effect| effect.target.as_deref() == Some("x"))
        .expect("superassignment effect");
    assert!(effect.target_enclosing_local);
}

#[test]
fn language_constants_do_not_become_external_bindings() {
    let parsed = parse_source(
        "f <- function() list(NULL, TRUE, FALSE, NA, NaN, Inf, NA_integer_, NA_real_, NA_complex_, NA_character_)",
    );
    let names = reference_names(&parsed);
    for constant in [
        "NULL",
        "TRUE",
        "FALSE",
        "NA",
        "NaN",
        "Inf",
        "NA_integer_",
        "NA_real_",
        "NA_complex_",
        "NA_character_",
    ] {
        assert!(
            !names.contains(&constant),
            "language constant {constant} leaked as a reference"
        );
    }
}

#[test]
fn call_argument_span_matches_selector_name_reference() {
    let parsed = parse_source("f <- function(x) .Call(.NAME = croot_f, x)");
    let expression = &parsed.expressions[0];
    let reference = expression
        .references
        .iter()
        .find(|reference| reference.name == "croot_f")
        .expect("selector reference");
    let call = expression
        .calls
        .iter()
        .find(|call| call.callee == ".Call")
        .expect("native call");
    let selector = call
        .arguments
        .iter()
        .find(|argument| argument.name.as_deref() == Some(".NAME"))
        .expect("named selector");

    assert_eq!(selector.value, Some(StaticArg::Symbol("croot_f".into())));
    assert_eq!(selector.span.as_ref(), Some(&reference.span));
}

#[test]
fn call_argument_records_definite_local_closure_identity() {
    let parsed = parse_source(
        "f <- function() { callback <- function(x) x; .Call(native_call, 1, callback) }",
    );
    let call = parsed.expressions[0]
        .calls
        .iter()
        .find(|call| call.callee == ".Call")
        .expect("native call");

    let closures = (0..call.arg_count())
        .map(|index| call.arg_is_local_closure(index))
        .collect::<Vec<_>>();
    assert_eq!(closures, [false, false, true]);
}

#[test]
fn equality_chains_do_not_correlate_later_branches() {
    let parsed = parse_source(
        r#"f <- function(alternative) {
            if (alternative == "less") {
                rr <- 1
            } else if (alternative == "greater") {
                rr <- 2
            } else if (alternative == "two.sided") {
                lowerrr <- 3
                upperrr <- 4
            } else {
                stop("bad alternative")
            }
            if (alternative == "less") rr
            else if (alternative == "greater") rr
            else lowerrr + upperrr
        }"#,
    );
    let names = reference_names(&parsed);
    assert!(names.contains(&"rr"));
    assert!(names.contains(&"lowerrr"));
    assert!(names.contains(&"upperrr"));
}

#[test]
fn repeated_null_queries_on_calls_do_not_prove_a_local_binding() {
    let parsed = parse_source(
        "f <- function() { if (!is.null(next_value())) fallback <- 1; if (!is.null(next_value())) fallback }",
    );
    assert!(
        reference_names(&parsed).contains(&"fallback"),
        "repeating a call can produce a different value and reach the namespace fallback"
    );
}

#[test]
fn later_import_from_replaces_an_earlier_one() {
    let mut imports = NamespaceImports::default();
    imports.add_import_from("first".into(), [("target".into(), "first_target".into())]);
    imports.add_import_from("second".into(), [("target".into(), "second_target".into())]);

    assert_eq!(
        imports.resolve("target"),
        NamespaceImportResolution::Imported {
            package: "second".into(),
            binding: "second_target".into(),
            effect_name: "second_target".into(),
        }
    );
}

#[test]
fn later_import_all_replaces_an_earlier_import_from() {
    let mut imports = NamespaceImports::default();
    imports.add_import_from("first".into(), [("target".into(), "target".into())]);
    imports.add_import_all(
        "later".into(),
        Some(BTreeMap::from([
            ("target".into(), "target_impl".into()),
            (".onLoad".into(), ".onLoad".into()),
        ])),
        Vec::new(),
    );

    assert_eq!(
        imports.resolve("target"),
        NamespaceImportResolution::Imported {
            package: "later".into(),
            binding: "target_impl".into(),
            effect_name: "target".into(),
        }
    );
    assert_eq!(
        imports.resolve(".onLoad"),
        NamespaceImportResolution::BaseFallback
    );
    assert_eq!(
        imports
            .names()
            .map(|names| names.into_keys().collect::<Vec<_>>()),
        Ok(vec![BindingName::from("target")])
    );
}

#[test]
fn missing_import_all_blocks_only_names_no_later_import_provides() {
    let mut imports = NamespaceImports::default();
    imports.add_import_all("missing".into(), None, Vec::new());
    imports.add_import_all(
        "later".into(),
        Some(BTreeMap::from([("target".into(), "target".into())])),
        Vec::new(),
    );

    assert_eq!(
        imports.resolve("target"),
        NamespaceImportResolution::Imported {
            package: "later".into(),
            binding: "target".into(),
            effect_name: "target".into(),
        }
    );
    assert_eq!(
        imports.resolve("other"),
        NamespaceImportResolution::MissingImportAll {
            package: "missing".into(),
            binding: "other".into(),
        }
    );
    assert_eq!(imports.names(), Err(&PackageName::from("missing")));
}

#[test]
fn superassignment_span_covers_a_value_that_starts_with_a_parenthesis() {
    let text = "f <- function() { x <<- (a == 1) + 0L }";
    let parsed = parse_source(text);
    let effect = &parsed.expressions[0].effects[0];

    assert_eq!(
        &text[effect.span.start..effect.span.end],
        "x <<- (a == 1) + 0L"
    );
}

#[test]
fn right_superassignment_span_starts_at_the_value() {
    let text = "f <- function() {\n  other <- 1\n  (a + b) ->> x\n}";
    let parsed = parse_source(text);
    let effect = &parsed.expressions[0].effects[0];

    assert_eq!(&text[effect.span.start..effect.span.end], "(a + b) ->> x");
}

#[test]
fn a_namespace_read_follows_the_value_that_reaches_it() {
    let stats = "ns <- asNamespace('stats')";
    let utils = "asNamespace('utils')";
    for (body, expected) in [
        (format!("{stats}; ns$x"), &["stats"][..]),
        (format!("{stats}; ns <- {utils}; ns$x"), &["utils"]),
        (
            format!("{stats}; if (flag) ns <- {utils}; ns$x"),
            &["stats", "utils"],
        ),
        (
            format!("{stats}; f <- function() ns$x; ns <- {utils}; f()"),
            &["stats", "utils"],
        ),
        (
            "asNamespace('stats') -> ns; m <- ns; ns <- 1; m$x".into(),
            &["stats"],
        ),
        (format!("ns <- 1; m <- ns; {stats}; m$x"), &[]),
        (format!("m <- ({stats}); m$x"), &["stats"]),
    ] {
        let parsed = parse_source(&format!("function(flag) {{ {body} }}"));
        let read = parsed.expressions[0]
            .namespace_uses
            .iter()
            .filter(|usage| matches!(usage.operation, NamespaceUseKind::Read { .. }))
            .map(|usage| match &usage.target {
                StaticEnvironment::Namespace(package) => package.to_string(),
                target => panic!("{target:?}"),
            })
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(
            read.iter().map(String::as_str).collect::<Vec<_>>(),
            expected,
            "{body}"
        );
    }
}

#[test]
fn a_local_closure_argument_is_a_closure_on_every_path() {
    for (body, expected) in [
        ("h <- function() 1", true),
        ("k <- function() 1; h <- k", true),
        ("if (flag) h <- function() 1 else h <- function() 2", true),
        ("h <- 'g'; if (flag) h <- function() 1", false),
        ("h <- p; if (flag) h <- function() 1", false),
    ] {
        let parsed = parse_source(&format!(
            "function(flag, p = 'g') {{ {body}; do.call(h, list()) }}"
        ));
        let call = parsed.expressions[0]
            .calls
            .iter()
            .find(|call| call.callee == "do.call")
            .unwrap();
        assert_eq!(call.arg_is_local_closure(0), expected, "{body}");
    }
}

#[test]
fn an_active_binding_target_ignores_unrelated_bindings_of_the_same_name() {
    for unrelated in [
        "e <- asNamespace('a'); function(e) makeActiveBinding('x', function() 1, e)",
        "e <- asNamespace('a'); e <- new.env(); makeActiveBinding('x', function() 1, e)",
    ] {
        let parsed = parse_source(&format!("f <- function() {{ {unrelated} }}"));
        assert!(
            parsed.expressions[0].active_bindings.is_empty(),
            "{unrelated}"
        );
    }
    let parsed = parse_source(
        "f <- function() { e <- asNamespace('a'); makeActiveBinding('x', function() 1, e) }",
    );
    assert_eq!(parsed.expressions[0].active_bindings.len(), 1);
}
