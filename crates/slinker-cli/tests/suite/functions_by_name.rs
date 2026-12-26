use crate::common::{LinkedFixture, assert_success};

fn assert_each_blocks(cases: &[&str], shared: impl Fn(usize) -> String, message: &str) {
    let code = cases
        .iter()
        .enumerate()
        .map(|(case, body)| {
            format!(
                "{}case{case} <- function(flag, given = 'x') {}\n",
                shared(case),
                body.replace("EACH", &format!("each{case}"))
            )
        })
        .collect::<String>();
    let exports = (0..cases.len())
        .map(|case| format!("export(case{case})\n"))
        .collect::<String>();
    let calls = (0..cases.len())
        .map(|case| format!("linkdep::case{case}(...)"))
        .collect::<Vec<_>>();
    let fixture = LinkedFixture::new(
        (
            &exports,
            &format!("helper <- function(x) paste('helped', x)\ndata <- 3\n{code}"),
        ),
        (
            "export(use)\n",
            &format!("use <- function(...) list({})\n", calls.join(", ")),
        ),
    );
    let result = fixture.build();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success());
    assert!(!fixture.output().exists());
    for (case, body) in cases.iter().enumerate() {
        let blocked = stderr.lines().any(|line| {
            line.contains(message)
                && [
                    format!("linkdep::case{case}:"),
                    format!("linkdep::each{case}:"),
                ]
                .iter()
                .any(|owner| line.contains(owner))
        });
        assert!(blocked, "{body} was accepted: {stderr}");
    }
}

fn fixture(body: &str) -> LinkedFixture {
    LinkedFixture::new(
        (
            "importFrom(tools, toTitleCase)\nexport(run)\n",
            &format!(
                "helper <- function(x) paste('helped', x)\nother <- function(x) paste('other', x)\ndata <- 3\nrun <- function(flag, given = 'x') {body}\n"
            ),
        ),
        ("export(use)\n", "use <- function(...) linkdep::run(...)\n"),
    )
}

#[test]
fn do_call_reaches_every_function_its_target_can_name() {
    let fixture = fixture(
        r#"{
            chosen <- if (flag) helper else other
            braced <- { alias <- helper; alias }
            c(
                do.call(paste, list("a", "b")),
                do.call(helper, list("x")),
                do.call(tools::toTitleCase, list("word")),
                do.call(base::toupper, list("base")),
                do.call(toTitleCase, list("word")),
                do.call(function(x) x, list("literal")),
                do.call(chosen, list("y")),
                do.call(braced, list("z")),
                match.fun(helper)("m")
            )
        }"#,
    );
    assert_success(&fixture.build(), "build functions passed by name");
    fixture.assert_behavior(
        "library(linkroot); same <- c('a b', 'helped x', 'Word', 'BASE', 'Word', 'literal'); stopifnot(identical(use(TRUE), c(same, 'helped y', 'helped z', 'helped m')), identical(use(FALSE), c(same, 'other y', 'helped z', 'helped m')))",
    );
}

#[test]
fn do_call_blocks_when_its_target_may_not_be_a_function() {
    assert_each_blocks(
        &[
            "do.call(given, list('x'))",
            "do.call(data, list('x'))",
            "do.call(letters, list('x'))",
            "do.call(absent, list('x'))",
            "{ chosen <- if (flag) helper; do.call(chosen, list('x')) }",
            "{ chosen <- if (flag) helper else given; do.call(chosen, list('x')) }",
        ],
        |_| String::new(),
        "do.call() ",
    );
}

#[test]
fn a_function_named_by_a_string_is_kept() {
    let fixture = fixture(
        r#"c(
            unlist(lapply("x", "helper")),
            sapply("x", FUN = "other", USE.NAMES = FALSE),
            mapply("helper", "y", USE.NAMES = FALSE)
        )"#,
    );
    assert_success(&fixture.build(), "build functions named by strings");
    fixture.assert_behavior(
        "library(linkroot); stopifnot(identical(use(TRUE), c('helped x', 'other x', 'helped y')))",
    );
}

#[test]
fn code_that_reaches_a_name_the_analysis_cannot_see_blocks() {
    assert_each_blocks(
        &[
            "lapply('x', paste0('hel', 'per'))",
            "mapply(paste0('hel', 'per'), 'x')",
            "Reduce(paste0('hel', 'per'), 'x')",
            "lapply('helper', match.fun)",
            "lapply('helper', get)",
            "mget(paste0('hel', 'per'), inherits = TRUE)",
            "mget(paste0('hel', 'per'), envir = topenv())",
            "{ evaluate <- eval; evaluate(quote(helper('x'))) }",
            "do.call(eval, list(quote(helper('x'))))",
            "do.call('eval', list(quote(helper('x'))))",
            "do.call(base::eval, list(quote(helper('x'))))",
            "{ evaluate <- base::eval; evaluate(quote(helper('x'))) }",
            "eval.parent(quote(helper('x')))",
            "base::eval.parent(call('helper', 'x'))",
            "as.function(alist(x = , helper(x)))",
            "{ made <- function() 1; body(made) <- quote(helper('x')); made() }",
            "{ made <- function(x) x; formals(made) <- alist(x = helper('x')); made() }",
        ],
        |_| String::new(),
        "",
    );
}

#[test]
fn a_wrapper_accepts_functions_when_every_caller_passes_one() {
    let wrapper = |calls: &str| {
        LinkedFixture::new(
            (
                "export(run)\n",
                &format!(
                    "each <- function(x, f, ...) unlist(lapply(x, f, ...))\nouter_each <- function(x, g) each(x, g)\nhelper <- function(x) paste('helped', x)\nrun <- function(flag, given = 'helper') {calls}\n"
                ),
            ),
            ("export(use)\n", "use <- function(...) linkdep::run(...)\n"),
        )
    };
    let known = wrapper(
        "c(each('a', helper), each('b', function(x) x), each('c', base::toupper), outer_each('d', helper))",
    );
    assert_success(&known.build(), "build a wrapper with known callers");
    known.assert_behavior(
        "library(linkroot); stopifnot(identical(use(TRUE), c('helped a', 'b', 'C', 'helped d')))",
    );
    assert_each_blocks(
        &[
            "EACH('a', given)",
            "outer_EACH('a', given)",
            "EACH('a', 'helper')",
            "EACH('a', paste0('hel', 'per'))",
            "{ EACH('a', helper); chosen <- helper; chosen <- given; EACH('a', chosen) }",
            "{ EACH('a', helper); EACH }",
            "do.call(EACH, list('a', given))",
            "{ result <- EACH('a', helper); helper <- given; result }",
        ],
        |case| {
            format!(
                "each{case} <- function(x, f, ...) unlist(lapply(x, f, ...))\nouter_each{case} <- function(x, g) each{case}(x, g)\n"
            )
        },
        "not every caller of `each",
    );
}

#[test]
fn a_local_wrapper_accepts_functions_when_every_call_passes_one() {
    let known = fixture(
        r#"{
            each <- function(x, f, ...) unlist(lapply(x, f, ...))
            twice <- function(x, g) each(each(x, g), g)
            c(each("a", helper), each("b", f = function(x) x), each("c", base::toupper), twice("d", other))
        }"#,
    );
    assert_success(&known.build(), "build a local wrapper with known callers");
    known.assert_behavior(
        "library(linkroot); stopifnot(identical(use(TRUE), c('helped a', 'b', 'C', 'other other d')))",
    );
    assert_each_blocks(
        &[
            "{ each <- function(x, f) lapply(x, f); each('a', given) }",
            "{ each <- function(x, f) lapply(x, f); each('a', 'helper') }",
            "{ each <- function(x, f) lapply(x, f); each('a', helper); each }",
            "{ each <- function(x, f) lapply(x, f); each('a', helper); do.call('each', list('a', given)) }",
            "{ each <- function(x, f) lapply(x, f); each('a', helper); environment()$each('a', given) }",
            "{ each <- function(x, f) lapply(x, f); each('a', helper); text <- 'each(1, given)'; text }",
            "{ each <- function(x, f = given) lapply(x, f); each('a', helper); each('a') }",
            "{ each <- function(x, f) { f <- given; lapply(x, f) }; each('a', helper) }",
            "{ each <- function(x, f) { assign('f', given); lapply(x, f) }; each('a', helper) }",
            "{ each <- function(x, f) { environment()$f <- given; lapply(x, f) }; each('a', helper) }",
            "{ each <- function(x, f) { { frame <- environment(); frame$f <- given }; lapply(x, f) }; each('a', helper) }",
            "{ each <- function(x, f) { delayedAssign('f', given); lapply(x, f) }; each('a', helper) }",
            "{ each <- function(x, f) { rm(f); lapply(x, f) }; each('a', helper) }",
            "{ each <- function(x, f) { (function() f <<- given)(); lapply(x, f) }; each('a', helper) }",
            "{ each <- function(x, f) { if (length(x) > 1) Recall('a', given); lapply(x, f) }; each('a', helper) }",
            "{ each <- function(x, f) lapply(x, f); chosen <- helper; result <- each('a', chosen); chosen <- given; result }",
            "{ each <- function(x, f) lapply(x, f); each <- function(x, f) lapply(x, f); each('a', given) }",
            "{ each <- function(x, ...) (function(f, ...) lapply(x, f))(...); each('a', given) }",
        ],
        |_| String::new(),
        "lapply() ",
    );
}

#[test]
fn a_parameter_tested_to_be_a_function_can_be_passed_on() {
    let fixture = LinkedFixture::new(
        (
            "export(run)\n",
            r#"asserted <- function(f) { stopifnot("no function" = is.function(f)); names(formals(f)) }
first <- function(f, n) { if (!is.function(f) || n < 1) stop("no function"); lapply(1, f) }
nested <- function(f) if (is.function(f)) function(x) lapply(x, f) else "none"
either <- function(f) if (!is.function(f)) "none" else vapply(1, f, 1)
operand <- function(f) is.function(f) && is.null(formals(f))
early <- function(f) { if (!(is.function(f))) { return("none") }; match.fun(f)(2) }
kept <- function(x) x + 1
run <- function(f) {
    if (!is.function(f)) return(list(nested(f), either(f), operand(f), early(f)))
    list(asserted(f), first(f, 1), nested(f)(3), either(f), operand(f), early(f), first(kept, 1))
}
"#,
        ),
        ("export(use)\n", "use <- function(f) linkdep::run(f)\n"),
    );
    assert_success(&fixture.build(), "build functions tested before use");
    fixture.assert_behavior(
        "library(linkroot); double <- function(y) y * 2; stopifnot(identical(use(double), list('y', list(2), list(6), 2, FALSE, 4, list(2))), identical(use('kept'), list('none', 'none', FALSE, 'none')))",
    );
    fixture.assert_generated_behavior_in_every_state(
        "library(linkroot); stopifnot(identical(use(function(y) y * 2)[[1]], 'y'), identical(use('kept')[[1]], 'none'))",
    );
}

#[test]
fn a_test_that_does_not_cover_the_use_does_not_accept_it() {
    assert_each_blocks(
        &[
            "{ if (is.function(given)) flag; lapply(1, given) }",
            "{ if (!is.function(given)) lapply(1, given) }",
            "{ if (!is.function(given)) warning('no'); lapply(1, given) }",
            "{ if (is.function(given)) stop('function'); lapply(1, given) }",
            "{ if (flag) stopifnot(is.function(given)); lapply(1, given) }",
            "if (is.function(given) || flag) lapply(1, given)",
            "{ if (!is.function(given) && flag) stop('no'); lapply(1, given) }",
            "{ stopifnot(is.function(given)); given <- 'helper'; lapply(1, given) }",
            "{ stopifnot(is.function(flag)); lapply(1, given) }",
            "{ lapply(1, given); stopifnot(is.function(given)) }",
            "{ try(stopifnot(is.function(given))); lapply(1, given) }",
            "{ check <- function() stopifnot(is.function(given)); lapply(1, given) }",
            "{ stopifnot <- function(...) NULL; stopifnot(is.function(given)); lapply(1, given) }",
            "{ quote(stopifnot(is.function(given))); lapply(1, given) }",
            "{ return <- function(...) NULL; if (!is.function(given)) return(1); lapply(1, given) }",
            "{ stopifnot(is.character(given)); lapply(1, given) }",
        ],
        |_| String::new(),
        "DynamicLookup",
    );
}
