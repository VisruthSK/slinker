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
        "shown <- function(e) deparse(conditionCall(e))\nrun <- function() c(tryCatch(linkbase::bad(1), error = shown), tryCatch(linkbase:::hidden(2), error = shown))\n",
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
