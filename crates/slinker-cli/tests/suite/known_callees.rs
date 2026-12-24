use crate::common::{LinkedFixture, assert_success};

const THINGS: &str = r#"
format.thing <- function(x, ...) "thing"
shape <- function(x) UseMethod("shape")
shape.thing <- function(x) "shape"
unrelated.helper <- function(x) "unused body"
"#;

fn fixture(run: &str) -> LinkedFixture {
    LinkedFixture::new(
        ("export(run)\n", &format!("{THINGS}\n{run}\n")),
        ("export(use)\n", "use <- function(...) linkdep::run(...)\n"),
    )
}

#[test]
fn calling_a_helper_written_in_the_same_function_keeps_no_unrelated_methods() {
    for run in [
        "run <- function(x) { helper <- function(y) y + 1L; helper(x) }",
        "run <- function(x) { `%plus%` <- function(a, b) a + b; x %plus% 1L }",
        "run <- function(x) { helper <- function(n) if (n > 0L) helper(n - 1L) + 1L else 1L; helper(x) }",
        "run <- function(x) { if (x > 1L) helper <- function(y) y + 1L else helper <- function(y) 2L; other <- helper; other(x) }",
    ] {
        let fixture = fixture(run);
        assert_success(&fixture.build(), run);
        assert!(
            !fixture.generated_code().contains("unused body"),
            "kept an unrelated method: {run}"
        );
        fixture.assert_behavior("stopifnot(identical(linkroot::use(1L), 2L))");
    }
}

#[test]
fn calling_a_function_through_another_name_or_a_parameter_keeps_no_unrelated_methods() {
    for run in [
        "add <- function(y) y + 1L\nrun <- function(x) { helper <- add; helper(x) }",
        "add <- function(y) y + 1L\ntwo <- function(y) 2L\nrun <- function(x) { helper <- if (x > 1L) add else two; helper(x) }",
        "add <- function(y) y + 1L\nrun <- function(x) { if (x > 1L) add <- function(y) y; add(x) }",
        "add <- function(y) y + 1L\napply_to <- function(f, y) f(y)\nrun <- function(x) apply_to(add, x)",
        "apply_to <- function(f, y) f(y)\nrun <- function(x) apply_to(function(y) y + 1L, x)",
        "add <- function(y) y + 1L\ninner <- function(g, y) g(y)\nouter_call <- function(f, y) inner(f, y)\nrun <- function(x) outer_call(add, x)",
    ] {
        let fixture = fixture(run);
        assert_success(&fixture.build(), run);
        assert!(
            !fixture.generated_code().contains("unused body"),
            "kept an unrelated method: {run}"
        );
        fixture.assert_generated_behavior("stopifnot(identical(linkroot::use(1L), 2L))");
    }
}

fn keeps_the_methods(run: &str, expected: &str) {
    let fixture = fixture(run);
    assert_success(&fixture.build(), run);
    fixture.assert_behavior(&format!(
        "stopifnot(identical(linkroot::use(structure(1, class = 'thing')), '{expected}'))"
    ));
}

#[test]
fn a_generic_with_another_name_keeps_its_methods() {
    keeps_the_methods(
        "run <- function(x) { helper <- format; helper(x) }",
        "thing",
    );
    keeps_the_methods(
        "run <- function(x) { helper <- base::format; helper(x) }",
        "thing",
    );
    keeps_the_methods("run <- function(x) { helper <- shape; helper(x) }", "shape");
}

#[test]
fn a_generic_passed_by_one_of_several_callers_keeps_its_methods() {
    keeps_the_methods(
        "apply_to <- function(f, y) f(y)\nrun <- function(x) { apply_to(identity, 1); apply_to(format, x) }",
        "thing",
    );
}

#[test]
fn a_generic_that_is_a_default_argument_keeps_its_methods() {
    keeps_the_methods(
        "apply_to <- function(f = format, y) f(y)\nrun <- function(x) apply_to(y = x)",
        "thing",
    );
}

#[test]
fn calling_a_closure_another_function_made_keeps_no_unrelated_methods() {
    for run in [
        "make <- function(by) function(y) y + by\nrun <- function(x) { add <- make(1L); add(x) }",
        "make <- function(by) { made <- function(y) y + by; class(made) <- 'maker'; made }\nrun <- function(x) { add <- make(1L); add(x) }",
    ] {
        let fixture = fixture(run);
        assert_success(&fixture.build(), run);
        assert!(
            !fixture.generated_code().contains("unused body"),
            "kept an unrelated method: {run}"
        );
        fixture.assert_behavior("stopifnot(identical(linkroot::use(1L), 2L))");
    }
}

#[test]
fn a_generic_returned_by_another_function_keeps_its_methods() {
    keeps_the_methods(
        "make <- function() format\nrun <- function(x) { made <- make(); made(x) }",
        "thing",
    );
    keeps_the_methods(
        "make <- function(plain) if (plain) function(y) 'plain' else format\nrun <- function(x) { made <- make(FALSE); made(x) }",
        "thing",
    );
}

#[test]
fn a_closure_that_dispatches_keeps_its_methods_when_another_function_made_it() {
    keeps_the_methods(
        "make <- function() function(y) format(y)\nrun <- function(x) { made <- make(); made(x) }",
        "thing",
    );
}

#[test]
fn a_function_passed_by_the_user_may_reach_every_method() {
    let fixture = LinkedFixture::new(
        (
            "export(run)\n",
            &format!("{THINGS}\nrun <- function(f, x) f(x)\n"),
        ),
        (
            "export(use)\n",
            "use <- function(f, x) linkdep::run(f, x)\n",
        ),
    );
    assert_success(&fixture.build(), "build a function that calls its argument");
    fixture.assert_behavior(
        "stopifnot(identical(linkroot::use(format, structure(1, class = 'thing')), 'thing'))",
    );
}

#[test]
fn a_renamed_dispatcher_keeps_its_methods_or_blocks() {
    let fixture = fixture(
        "run <- function(x) { shape <- function(y) { use <- UseMethod; use('shape') }; shape(x) }",
    );
    if fixture.build().status.success() {
        fixture.assert_behavior(
            "stopifnot(identical(linkroot::use(structure(1, class = 'thing')), 'shape'))",
        );
    } else {
        assert!(!fixture.output().exists());
    }
}

#[test]
fn a_helper_that_dispatches_keeps_the_methods_it_reaches() {
    for (run, expected) in [
        (
            "run <- function(x) { helper <- function(y) shape(y); helper(x) }",
            "shape",
        ),
        (
            "run <- function(x) { helper <- function(y) format(y); helper(x) }",
            "thing",
        ),
        (
            "run <- function(x) { shape <- function(y) UseMethod('shape'); shape(x) }",
            "shape",
        ),
    ] {
        let fixture = fixture(run);
        assert_success(&fixture.build(), run);
        fixture.assert_behavior(&format!(
            "stopifnot(identical(linkroot::use(structure(1, class = 'thing')), '{expected}'))"
        ));
    }
}

#[test]
fn a_helper_that_may_be_replaced_while_running_still_finds_every_method() {
    for change in [
        "name <- 'helper'; assign(name, base::format)",
        "name <- 'helper'; list2env(stats::setNames(list(base::format), name), environment())",
        "body(helper) <- as.call(list(base::format, quote(y)))",
        "body(first) <- as.call(list(base::format, quote(y))); helper <- first",
        "(function() helper <<- base::format)()",
    ] {
        let run = format!(
            "run <- function(x) {{ first <- function(y) 'closure'; helper <- first; {change}; helper(x) }}"
        );
        let fixture = fixture(&run);
        let result = fixture.build();
        if result.status.success() {
            fixture.assert_behavior(
                "stopifnot(identical(linkroot::use(structure(1, class = 'thing')), 'thing'))",
            );
        } else {
            assert!(!fixture.output().exists(), "{run}");
        }
    }
}
