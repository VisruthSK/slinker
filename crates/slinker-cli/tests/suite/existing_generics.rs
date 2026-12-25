use crate::common::{LinkedFixture, assert_success};

const METHODS: &str = r#"
format.thing <- function(x, ...) "format"
shape.thing <- function(x) "shape"
"#;
const CALL: &str = "run <- function(x, f) f(x)";
const THING: &str = "thing <- structure(1, class = 'thing')";

fn linked(code: &str) -> String {
    format!("{METHODS}\n{CALL}\n{code}\n")
}

fn assert_shape_is_found(fixture: &LinkedFixture, generic: &str) {
    assert_success(&fixture.build(), generic);
    fixture.assert_behavior(&format!(
        "{THING}; stopifnot(identical(linkroot::use(thing, {generic}), 'shape'))"
    ));
}

#[test]
fn an_unidentified_call_keeps_only_methods_of_functions_that_exist() {
    let fixture = LinkedFixture::new(
        ("export(run)\n", &linked("")),
        ("export(use)\n", "use <- function(...) linkdep::run(...)\n"),
    );
    assert_success(&fixture.build(), "build");
    fixture.assert_behavior(&format!(
        "{THING}; stopifnot(identical(linkroot::use(thing, format), 'format'))"
    ));
    fixture.assert_generated_behavior_in_every_state(&format!(
        "{THING}; shape <- function(x) UseMethod('shape'); \
         message <- tryCatch(linkroot::use(thing, shape), error = conditionMessage); \
         stopifnot(grepl('`linkdep::shape.thing` was removed by slinker', message, fixed = TRUE))"
    ));
}

#[test]
fn an_unidentified_call_keeps_methods_of_generics_in_the_program() {
    for (linked_code, root_code) in [
        (
            "",
            "shape <- function(x) UseMethod('shape')\nuse <- function(...) linkdep::run(...)",
        ),
        (
            "",
            "shape <- function(x) UseMethod('shape')\nuse <- function(x, f) { assign('shape', f); linkdep::run(x, shape) }",
        ),
        (
            "helper <- function(x) UseMethod('shape')",
            "shape <- function(x) UseMethod('shape')\nuse <- function(...) linkdep::run(...)",
        ),
    ] {
        let fixture = LinkedFixture::new(
            ("export(run)\n", &linked(linked_code)),
            ("export(use, shape)\n", &format!("{root_code}\n")),
        );
        assert_shape_is_found(&fixture, "linkroot::shape");
    }
}

#[test]
fn an_unidentified_call_keeps_methods_of_a_generic_named_only_in_its_dispatch() {
    let fixture = LinkedFixture::new(
        ("export(run)\n", &linked("")),
        (
            "export(use, outline)\n",
            "outline <- function(x) UseMethod('shape')\nuse <- function(...) linkdep::run(...)\n",
        ),
    );
    assert_shape_is_found(&fixture, "linkroot::outline");
}

#[test]
fn an_unidentified_call_keeps_methods_of_external_generics() {
    let fixture = LinkedFixture::with_external(
        ("export(run)\n", &linked("")),
        (
            "export(shape)\n",
            "shape <- function(x) UseMethod('shape')\n",
        ),
        (
            "export(use)\n",
            "use <- function(...) { requireNamespace('extdep', quietly = TRUE); linkdep::run(...) }\n",
        ),
    );
    assert_success(&fixture.build_with(&["--external", "extdep"]), "build");
    fixture.assert_behavior(&format!(
        "{THING}; stopifnot(identical(linkroot::use(thing, extdep::shape), 'shape'))"
    ));
}
