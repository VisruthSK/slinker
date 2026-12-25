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

fn finds_every_method_or_blocks(replace: &str, call: &str) {
    let run = format!(
        "{replace}\nrun <- function(x) {{ helper <- function(y) 'closure'; {call}; helper(x) }}"
    );
    let fixture = fixture(&run);
    if fixture.build().status.success() {
        fixture.assert_behavior(
            "stopifnot(identical(linkroot::use(structure(1, class = 'thing')), 'thing'))",
        );
    } else {
        assert!(!fixture.output().exists(), "{run}");
    }
}

macro_rules! replaced_helpers {
    ($($name:ident: $replace:expr, $call:expr;)*) => {
        mod replaced_helper_finds_every_method {
            $(#[test]
            fn $name() {
                super::finds_every_method_or_blocks($replace, $call);
            })*
        }
    };
}

replaced_helpers! {
    caller_frame_assigned: "set <- function(env = parent.frame()) assign('helper', base::format, envir = env)", "set()";
    caller_frame_member: "set <- function() { env <- parent.frame(); env$helper <- base::format }", "set()";
    caller_frame_passed_on: "put <- function(env) env[['helper']] <- base::format\nset <- function() put(parent.frame())", "set()";
    caller_frame_by_number: "set <- function() { env <- sys.frame(-1L); env$helper <- base::format }", "set()";
    caller_frame_in_all_frames: "set <- function() { frames <- sys.frames(); env <- frames[[length(frames) - 1L]]; env$helper <- base::format }", "set()";
    caller_frame_evaluated: "set <- function() eval(quote(helper <- base::format), parent.frame())", "set()";
    caller_frame_from_list: "set <- function() list2env(list(helper = base::format), parent.frame())", "set()";
    caller_frame_delayed: "set <- function() delayedAssign('helper', base::format, assign.env = parent.frame())", "set()";
    caller_frame_active: "set <- function() { env <- parent.frame(); rm('helper', envir = env); makeActiveBinding('helper', function() base::format, env) }", "set()";
    own_frame_passed: "put <- function(env) env$helper <- base::format", "put(environment())";
    own_frame_from_stack: "put <- function(env) env$helper <- base::format", "put(sys.frame(sys.nframe()))";
    own_frame_in_list: "put <- function(held) { env <- held$env; env$helper <- base::format }", "put(list(env = environment()))";
    own_frame_as_parent: "put <- function(child) { env <- parent.env(child); env$helper <- base::format }", "put(new.env())";
    closure_environment: "put <- function(f) { env <- environment(f); env$helper <- base::format }", "put(function() 1)";
    closure_environment_by_list: "put <- function(f) { env <- as.list(environment(f$f)); env2 <- environment(f$f); env2$helper <- base::format }", "put(list(f = function() 1))";
    returned_closure_environment: "put <- function(f) { env <- environment(f); env$helper <- base::format }\nmake <- function(f) f", "kept <- make(function() 1); put(kept)";
    formula_attribute: "put <- function(f) { env <- attr(f, '.Environment'); env$helper <- base::format }", "put(~1)";
    formula_attributes: "put <- function(f) { env <- attributes(f)$.Environment; env$helper <- base::format }", "put(~1)";
    formula_in_list: "put <- function(held) { env <- attr(held[[1L]], '.Environment'); env$helper <- base::format }", "put(list(y ~ x))";
    formula_function: "put <- function(f) { env <- attr(f, '.Environment'); env$helper <- base::format }", "put(stats::as.formula('y ~ x'))";
    captured_object: "capture <- function(expr) structure(list(substitute(expr)), .Environment = parent.frame())\nput <- function(q) { env <- attr(q, '.Environment'); env$helper <- base::format }", "put(capture(x))";
    promise_argument: "set <- function(value) value", "set(helper <- base::format)";
    local_block: "set <- function(value) value", "(function() helper <<- base::format)()";
}
