use crate::common::{LinkedFixture, assert_success};

const NAMESPACE: &str = "S3method(as.list, noisy)\n";
const METHOD: &str = "as.list.noisy <- function(x, ...) { cat('ran\\n'); unclass(x) }";
const REACHES_NAMESPACE: &str = "asNamespace('linkdep')$run";

fn fixture(namespace: &str, code: &str, hook: &str) -> LinkedFixture {
    LinkedFixture::new(
        (
            &format!("export(run)\n{namespace}"),
            &format!(
                "{code}\n.onLoad <- function(libname, pkgname) {{ {hook}; invisible() }}\nrun <- function() 1L\n"
            ),
        ),
        (
            "importFrom(linkdep, run)\nexport(use)\n",
            "use <- function() run()\n",
        ),
    )
}

fn assert_blocks(code: &str, hook: &str) {
    assert_blocks_with(code, hook, "Linked load hook runs `cat`");
}

fn assert_blocks_with(code: &str, hook: &str, reason: &str) {
    let fixture = fixture(NAMESPACE, &format!("{METHOD}\n{code}"), hook);
    let result = fixture.build();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success(), "{hook} was accepted");
    assert!(!fixture.output().exists());
    assert!(stderr.contains(reason), "{hook}: {stderr}");
}

fn assert_accepts(code: &str, hook: &str) {
    let fixture = fixture(NAMESPACE, &format!("{METHOD}\n{code}"), hook);
    assert_success(&fixture.build(), hook);
    fixture.assert_behavior("stopifnot(identical(linkroot::use(), 1L))");
}

#[test]
fn a_hook_that_never_mentions_its_namespace_runs_registered_methods() {
    assert_blocks("", "sapply(structure(list(1), class = 'noisy'), identity)");
}

#[test]
fn a_hook_that_makes_no_object_of_the_class_does_not_run_the_method() {
    assert_accepts(
        "",
        &format!("sapply(list(1), identity); {REACHES_NAMESPACE}"),
    );
}

#[test]
fn a_stored_object_of_the_class_runs_the_method() {
    assert_blocks(
        "held <- structure(list(1), class = 'noisy')",
        "sapply(held, identity)",
    );
}

#[test]
fn an_object_inside_a_stored_object_runs_the_method() {
    assert_blocks(
        "held <- structure(list(), inner = list(structure(list(1), class = 'noisy')))",
        "sapply(attr(held, 'inner')[[1]], identity)",
    );
}

#[test]
fn an_object_in_a_stored_environment_runs_the_method() {
    assert_blocks(
        "held <- local({ inner <- structure(list(1), class = 'noisy'); environment() })",
        "sapply(held$inner, identity)",
    );
}

#[test]
fn a_stored_object_read_through_the_namespace_runs_the_method() {
    assert_blocks(
        "held <- structure(list(1), class = 'noisy')",
        "sapply(topenv(environment())$held, identity)",
    );
    assert_blocks(
        "held <- structure(list(1), class = 'noisy')",
        "sapply(asNamespace('linkdep')$held, identity)",
    );
}

#[test]
fn a_stored_object_the_hook_does_not_reach_does_not_run_the_method() {
    assert_accepts(
        "held <- structure(list(1), class = 'noisy')",
        REACHES_NAMESPACE,
    );
}

#[test]
fn assigning_the_class_runs_the_method() {
    assert_blocks("", "x <- list(1); class(x) <- 'noisy'; sapply(x, identity)");
    assert_blocks(
        "",
        "x <- list(1); attr(x, 'class') <- c('other', 'noisy'); sapply(x, identity)",
    );
}

#[test]
fn assigning_another_class_does_not_run_the_method() {
    for assignment in [
        "class(x) <- 'other'",
        "class(x) <- c('other', 'another')",
        "attr(x, 'class') <- 'other'",
        "attr(x, 'units') <- 'other'",
        "x <- `class<-`(x, 'other')",
        "x <- `attr<-`(x, 'class', 'other')",
    ] {
        assert_accepts(
            "",
            &format!("x <- list(1); {assignment}; sapply(x, identity)"),
        );
    }
}

#[test]
fn assigning_part_of_a_class_runs_the_method() {
    assert_blocks(
        "",
        "x <- structure(list(1), class = 'other'); class(x)[1] <- 'noisy'; sapply(x, identity)",
    );
}

#[test]
fn a_class_named_by_the_packages_own_function_runs_the_method() {
    for (name, call) in [("c", "c('other')"), ("class", "class(x)")] {
        assert_blocks(
            &format!("{name} <- function(...) 'noisy'"),
            &format!("x <- list(1); y <- structure(x, class = {call}); sapply(y, identity)"),
        );
    }
}

#[test]
fn a_computed_class_runs_the_method() {
    assert_blocks(
        "",
        "x <- structure(list(1), class = paste0('noi', 'sy')); sapply(x, identity)",
    );
}

#[test]
fn another_class_does_not_run_the_method() {
    assert_accepts(
        "",
        "x <- structure(list(1), class = 'quiet'); base::sapply(x, base::identity)",
    );
}

#[test]
fn a_function_given_by_name_runs_the_method() {
    assert_blocks(
        "",
        "x <- lapply(list(1), 'structure', class = 'noisy')[[1]]; sapply(x, identity)",
    );
}

#[test]
fn a_value_from_another_package_runs_the_method_only_with_its_class() {
    assert_accepts("", "sapply(utils::head(list(1)), identity)");
    assert_accepts(
        "",
        "sapply(utils::head(structure(list(1), class = 'noisy')), identity)",
    );
    assert_blocks_with(
        "",
        "sapply(stats::setNames(structure(list(1), class = 'noisy'), 'a'), identity)",
        "through .onLoad > sapply > as.list > as.list.noisy",
    );
}

#[test]
fn a_value_looked_up_in_a_list_is_unknown() {
    assert_blocks_with(
        "",
        "sapply(get('x', list(x = list(1))), identity)",
        "cannot follow: `sapply(",
    );
}

#[test]
fn an_unset_option_runs_only_the_methods_of_its_default() {
    assert_accepts("", "if (isTRUE(getOption('slinker.example'))) stop('set')");
    assert_accepts("", "sapply(getOption('slinker.example'), identity)");
    assert_blocks(
        "",
        "sapply(getOption('slinker.example', structure(list(1), class = 'noisy')), identity)",
    );
}

#[test]
fn an_option_read_through_the_calling_frame_runs_the_method() {
    assert_blocks(
        "helper <- function() sapply(parent.frame()$x, identity)",
        "x <- getOption('slinker.example', structure(list(1), class = 'noisy')); helper()",
    );
}

fn registered_in_the_hook(class: &str, object: &str) -> String {
    format!(
        "registerS3method('as.list', '{class}', function(x, ...) {{ cat('ran\\n'); unclass(x) }}, envir = baseenv()); sapply({object}, identity)"
    )
}

#[test]
fn a_method_the_hook_registers_runs_only_for_an_object_of_its_class() {
    assert_accepts("", &registered_in_the_hook("loud", "list(1)"));
    assert_blocks(
        "",
        &registered_in_the_hook("loud", "structure(list(1), class = 'loud')"),
    );
}

#[test]
fn an_error_r_raises_runs_its_method() {
    for (class, expression) in [
        ("subscriptOutOfBoundsError", "list()[[1]]"),
        ("notSubsettableError", "sum[1]"),
        ("missingArgError", "(function(z) z)()"),
    ] {
        let fixture = fixture(
            &format!("S3method(as.character, {class})\n"),
            &format!("as.character.{class} <- function(x, ...) {{ cat('ran\\n'); 'error' }}"),
            &format!("tryCatch({expression}, error = function(x) as.character(x))"),
        );
        let result = fixture.build();
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(!result.status.success(), "{class} was accepted");
        assert!(
            stderr.contains("slinker cannot follow: `as.character(x)`"),
            "{class}: {stderr}"
        );
    }
}

#[test]
fn a_method_that_changes_its_dispatch_class_runs_the_other_method() {
    let fixture = fixture(
        "S3method(as.list, noisy)\nS3method(as.list, quiet)\n",
        &format!(
            "{METHOD}\nas.list.quiet <- function(x, ...) {{ .Class <- 'noisy'; NextMethod() }}"
        ),
        "sapply(structure(list(1), class = 'quiet'), identity)",
    );
    let result = fixture.build();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success(), "the method was accepted");
    assert!(stderr.contains("`NextMethod()`"), "{stderr}");
}

#[test]
fn a_method_registered_under_a_class_read_from_the_session_blocks() {
    assert_blocks_with(
        "",
        "registerS3method('as.list', Sys.getenv('SLINKER_CLASS', 'loud'), function(x, ...) x, envir = baseenv())",
        "cannot follow",
    );
}
