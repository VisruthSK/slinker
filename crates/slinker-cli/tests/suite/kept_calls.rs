use crate::common::{LinkedFixture, assert_success};

const BASE: (&str, &str) = (
    "export(bad, value, 'setx<-')\n",
    "bad <- function(x) stop('no')\nvalue <- function() 'real'\nhidden <- function(x) stop('hidden')\n`setx<-` <- function(x, value) c(x, value)\n",
);
const DECOY: (&str, &str) = (
    "export(bad, value, 'setx<-')\n",
    "bad <- function(x) 'decoy'\nvalue <- function() 'decoy'\nhidden <- function(x) 'decoy'\n`setx<-` <- function(x, value) 'decoy'\n",
);
const ROOT: (&str, &str) = (
    "importFrom(linkdep, run)\nexport(use)\n",
    "use <- function() run()\n",
);

fn assert_same_beside_another_linkbase(run: &str, expected: &str) {
    let fixture = LinkedFixture::with_linked_base(BASE, ("export(run)\n", run), ROOT);
    assert_success(&fixture.build(), run);
    let behavior = format!("stopifnot(identical(linkroot::use(), {expected}))");
    fixture.assert_generated_behavior(&behavior);
    fixture.assert_generated_behavior_beside("linkbase", DECOY, &behavior);
    fixture.assert_generated_behavior_beside(
        "linkbase",
        DECOY,
        &format!("loadNamespace('linkbase'); {behavior}"),
    );
}

#[test]
fn errors_from_linked_code_show_the_call_as_written() {
    assert_same_beside_another_linkbase(
        "shown <- function(e) deparse(conditionCall(e))\nrun <- function() { first <- tryCatch(linkbase::bad(1), error = shown); second <- tryCatch(linkbase:::hidden(2), error = shown); c(first, second) }\n",
        "c('linkbase::bad(1)', 'linkbase:::hidden(2)')",
    );
}

#[test]
fn a_qualified_replacement_call_uses_the_private_copy() {
    assert_same_beside_another_linkbase(
        "run <- function() { x <- 1; linkbase::setx(x) <- 3; x }\n",
        "c(1, 3)",
    );
}

#[test]
fn a_linked_formula_keeps_the_text_of_its_terms() {
    assert_same_beside_another_linkbase(
        "run <- function() names(stats::model.frame(~ paste(linkbase::value(), x), data.frame(x = 'a')))\n",
        "'paste(linkbase::value(), x)'",
    );
}

#[test]
fn a_call_evaluated_away_from_its_namespace_uses_the_private_copy() {
    let fixture = LinkedFixture::with_external(
        (
            "export(run, value)\n",
            "value <- function() 'real'\nrun <- function() extdep::elsewhere(linkdep::value())\n",
        ),
        (
            "export(elsewhere)\n",
            "elsewhere <- function(x) eval(substitute(x), list(), baseenv())\n",
        ),
        ROOT,
    );
    fixture.declare_linked_imports("extdep");
    assert_success(&fixture.build_with(&["--external", "extdep"]), "build");
    fixture.assert_generated_behavior_beside(
        "extdep",
        (
            "export(elsewhere)\n",
            "elsewhere <- function(x) eval(substitute(x), list(), baseenv())\n",
        ),
        "stopifnot(identical(linkroot::use(), 'real'))",
    );
}

const EVALUATORS: (&str, &str) = (
    "export(elsewhere, evaluate)\nS3method(format, linkcls)\nS3method(c, linkcls)\nS3method('+', linkcls)\nS3method('[', linkcls)\n",
    "elsewhere <- function(x) eval(substitute(x), list(), baseenv())\nevaluate <- function(code) eval(code, list(), baseenv())\nformat.linkcls <- function(x, ...) eval(substitute(x), list(), baseenv())\nc.linkcls <- function(x, ...) eval(substitute(x), list(), baseenv())\n`+.linkcls` <- function(e1, e2) eval(substitute(e1), list(), baseenv())\n`[.linkcls` <- function(x, i) eval(substitute(i), list(), baseenv())\n",
);
const LINKED_DECOY: (&str, &str) = (
    "export(run, value, object, captured)\n",
    "run <- function() 'decoy'\nvalue <- function() 'decoy'\nobject <- function() structure('decoy', class = 'linkcls')\ncaptured <- 'decoy'\n",
);

fn assert_captured_code_uses_the_private_copy(linked: &str, expected: &str) {
    let linked = format!(
        "value <- function() 'real'\nobject <- function() structure('real', class = 'linkcls')\n{linked}"
    );
    let fixture = LinkedFixture::with_external(
        ("export(run, value, object, captured)\n", &linked),
        EVALUATORS,
        ROOT,
    );
    fixture.declare_linked_imports("extdep");
    assert_success(&fixture.build_with(&["--external", "extdep"]), &linked);
    let behavior = format!("stopifnot(identical(linkroot::use(), {expected}))");
    fixture.assert_generated_behavior(&behavior);
    fixture.assert_generated_behavior_beside("linkdep", LINKED_DECOY, &behavior);
    fixture.assert_generated_behavior_beside(
        "linkdep",
        LINKED_DECOY,
        &format!("loadNamespace('linkdep'); {behavior}"),
    );
}

#[test]
fn an_argument_forwarded_through_dots_uses_the_private_copy() {
    assert_captured_code_uses_the_private_copy(
        "captured <- function(...) extdep::elsewhere(...)\nrun <- function() captured(linkdep::value())\n",
        "'real'",
    );
}

#[test]
fn an_argument_captured_by_substitute_uses_the_private_copy() {
    assert_captured_code_uses_the_private_copy(
        "captured <- function(x) extdep::evaluate(substitute(x))\nrun <- function() captured(linkdep::value())\n",
        "'real'",
    );
}

#[test]
fn an_argument_captured_by_match_call_uses_the_private_copy() {
    assert_captured_code_uses_the_private_copy(
        "captured <- function(x) extdep::evaluate(match.call()[[2]])\nrun <- function() captured(linkdep::value())\n",
        "'real'",
    );
}

#[test]
fn an_argument_captured_by_sys_call_uses_the_private_copy() {
    assert_captured_code_uses_the_private_copy(
        "captured <- function(x) extdep::evaluate(sys.call()[[2]])\nrun <- function() captured(linkdep::value())\n",
        "'real'",
    );
}

#[test]
fn an_argument_captured_by_a_helper_uses_the_private_copy() {
    assert_captured_code_uses_the_private_copy(
        "captured <- function(x) helper()\nhelper <- function() extdep::evaluate(sys.call(-1)[[2]])\nrun <- function() captured(linkdep::value())\n",
        "'real'",
    );
}

#[test]
fn a_function_named_in_its_captured_call_uses_the_private_copy() {
    assert_captured_code_uses_the_private_copy(
        "captured <- function() is.function(extdep::evaluate(sys.call()[[1]]))\nrun <- function() linkdep::captured()\n",
        "TRUE",
    );
}

#[test]
fn an_argument_captured_by_a_method_uses_the_private_copy() {
    for call in [
        "unclass(format(linkdep::object()))",
        "unclass(c(linkdep::object()))",
        "unclass(linkdep::object() + 1)",
        "{ x <- object(); x[linkdep::value()] }",
    ] {
        assert_captured_code_uses_the_private_copy(
            &format!("captured <- NULL\nrun <- function() {{ extdep::evaluate(1); {call} }}\n"),
            "'real'",
        );
    }
}

#[test]
fn an_argument_captured_by_a_callback_uses_the_private_copy() {
    for (functions, passes_the_argument) in [
        (
            "captured <- function(x, callback) callback()\nrun <- function() captured(linkdep::value(), reader)\n",
            "identical(call[[1]], as.name('captured'))",
        ),
        (
            "captured <- function() NULL\ninternal <- function(x, callback) lapply(1, callback)[[1]]\nrun <- function() internal(linkdep::value(), reader)\n",
            "identical(as.list(call)[-(1:2)], list(as.name('reader')))",
        ),
    ] {
        assert_captured_code_uses_the_private_copy(
            &format!(
                "{functions}reader <- function(...) extdep::evaluate(Find(function(call) {passes_the_argument}, sys.calls())[[2]])\n"
            ),
            "'real'",
        );
    }
}
