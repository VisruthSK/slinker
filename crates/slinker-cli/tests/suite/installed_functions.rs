use crate::common::{LinkedFixture, assert_success};

const DEFAULT_WITH_DATA: &str = "formals(choose)$option <- c('first', 'second')\nformals(choose)$extra <- list(1L, NULL, c(a = 1/3))\n";

fn root(code: &'static str) -> (&'static str, &'static str) {
    ("importFrom(linkdep, choose)\nexport(run)\n", code)
}

fn assert_blocks(fixture: &LinkedFixture, message: &str) {
    let result = fixture.build();
    let error = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success(), "built");
    assert!(error.contains(message), "{error}");
    assert!(!fixture.output().exists());
}

#[test]
fn a_default_holding_data_is_kept_exactly() {
    let code = format!(
        "choose <- function(option, extra) list(match.arg(option), extra)\n{DEFAULT_WITH_DATA}"
    );
    let fixture = LinkedFixture::new(
        ("export(choose)\n", &code),
        root("run <- function() list(choose(), formals(choose))\n"),
    );
    assert_success(&fixture.build(), "build");
    fixture.assert_behavior(
        "r <- linkroot::run(); stopifnot(identical(r[[1]], list('first', list(1L, NULL, c(a = 1/3)))), \
         identical(r[[2]]$option, c('first', 'second')), identical(r[[2]]$extra, r[[1]][[2]]))",
    );
}

#[test]
fn a_function_with_data_in_a_default_keeps_its_package_calls() {
    let code = format!(
        "helper <- function() 1\nchoose <- function(option, extra) linkdep::helper()\n{DEFAULT_WITH_DATA}"
    );
    let fixture = LinkedFixture::new(
        ("export(choose, helper)\n", &code),
        root("run <- function() choose()\n"),
    );
    assert_success(&fixture.build(), "build");
    fixture.assert_behavior("stopifnot(identical(linkroot::run(), 1))");
}

#[test]
fn a_function_with_data_in_a_default_blocks_when_it_must_be_rewritten() {
    let code = format!(
        "helper <- function() 1\nchoose <- function(option, extra) local(linkdep::helper())\n{DEFAULT_WITH_DATA}"
    );
    let fixture = LinkedFixture::new(
        ("export(choose, helper)\n", &code),
        root("run <- function() choose()\n"),
    );
    assert_blocks(&fixture, "needs a code relocation");
}

#[test]
fn a_default_holding_more_than_plain_data_blocks() {
    for held in [
        "structure(1, class = 'special')",
        "matrix(1:4, 2)",
        "list(function() 1)",
        "list(quote(f(x)))",
        "new.env()",
    ] {
        let code = format!("choose <- function(option) option\nformals(choose)$option <- {held}\n");
        let fixture = LinkedFixture::new(
            ("export(choose)\n", &code),
            root("run <- function() choose()\n"),
        );
        assert_blocks(&fixture, "source_mismatch");
    }
}

#[test]
fn functions_with_source_references_are_rewritten() {
    let mut fixture = LinkedFixture::new(
        (
            "export(choose, helper, plain)\n",
            "helper <- function(x) x + 1\nplain <- function(x) { x } # kept\nchoose <- function(x, f = function(y) { y * 2 }) {\n  # kept\n  inner <- function(z) { linkdep::helper(z) }\n  inner(f(x))\n}\n",
        ),
        root("run <- function(x) choose(x)\nshown <- function() linkdep::plain\n"),
    );
    fixture.install_with("R_KEEP_PKG_SOURCE", "yes");
    fixture.assert_original_behavior(
        "stopifnot(!is.null(attr(linkdep::choose, 'srcref')), identical(linkroot::run(3), 7))",
    );
    assert_success(&fixture.build(), "build");
    fixture.assert_generated_behavior_in_every_state(
        "stopifnot(identical(linkroot::run(3), 7), \
         identical(as.character(attr(linkroot:::shown(), 'srcref')), 'function(x) { x }'))",
    );
}

const CALLED_CALLS: &str = r#"
adder <- function(a) function(b) list(a, b, sys.call())
choose <- function(x, y = (adder)(1)(2), z = ((adder)(1))(2)) {
  shown <- substitute(y)
  nested <- (adder)((adder)(1)(2))(3)
  list(x, y, z, shown, nested, quote((adder)(x)(y)(z)), sys.function())
}
"#;

const OWN_PARENTHESIS: &str = r#"
`(` <- function(x) stop("the package's own parenthesis function ran")
adder <- function(a) function(b) function(c) list(a, b, c, sys.call())
choose <- function(x, y = adder(1)(2)(3)) {
  list(x, y, substitute(y), adder(adder(1)(2)(3))(4)(5), sys.function())
}
"#;

const SHOWN: &str =
    "shown <- function(r) { n <- length(r); r[[n]] <- list(formals(r[[n]]), body(r[[n]])); r }";

fn assert_code_is_unchanged(code: &str) {
    let own = format!(
        "{}run <- function() list(linkdep::choose(0), own(0))\n",
        code.replace("choose <-", "own <-")
    );
    let fixture = LinkedFixture::new(("export(choose)\n", code), ("export(run, own)\n", &own));
    assert_success(&fixture.build(), "build");
    let expected = fixture.path_for_r("original-results.rds");
    fixture.assert_original_behavior(&format!(
        "{SHOWN}; saveRDS(lapply(linkroot::run(), shown), '{expected}')"
    ));
    fixture.assert_generated_behavior_in_every_state(&format!(
        "{SHOWN}; stopifnot(identical(lapply(linkroot::run(), shown), readRDS('{expected}')))"
    ));
}

#[test]
fn calls_to_the_result_of_a_call_keep_their_code() {
    assert_code_is_unchanged(CALLED_CALLS);
}

#[test]
fn the_build_adds_no_call_to_a_package_s_own_parenthesis_function() {
    assert_code_is_unchanged(OWN_PARENTHESIS);
}

#[test]
fn a_reference_inside_a_call_to_the_result_of_a_call_is_linked() {
    let fixture = LinkedFixture::new(
        ("export(choose)\n", "choose <- function(x) x\n"),
        root(
            "run <- function() linkdep::choose((function(a) function(b) a)((function(a) function(b) a)(1)(2))(3))\n",
        ),
    );
    assert_success(&fixture.build(), "build");
    fixture.assert_behavior("stopifnot(identical(linkroot::run(), 1))");
}
