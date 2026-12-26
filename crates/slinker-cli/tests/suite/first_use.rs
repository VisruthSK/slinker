use crate::common::{LinkedFixture, assert_success};

const COUNTED_LOAD: &str = "export(run)\nS3method(format, linkcls)\n";

fn root_calling_through_the_package_name() -> (&'static str, &'static str) {
    ("export(use)\n", "use <- function() linkdep::run()\n")
}

#[test]
fn a_package_loads_when_its_first_function_is_used() {
    let fixture = LinkedFixture::new(
        (
            COUNTED_LOAD,
            "state <- new.env()\n.onLoad <- function(libname, pkgname) state$seen <- c(state$seen, getOption('linkdep.when'))\nformat.linkcls <- function(x, ...) 'linked'\nrun <- function() state$seen\n",
        ),
        root_calling_through_the_package_name(),
    );
    assert_success(&fixture.build(), "build a package loaded on first use");
    let behavior = "value <- structure(1, class = 'linkcls'); options(linkdep.when = 'start'); loadNamespace('linkroot'); stopifnot(identical(unname(format(value)), '1')); options(linkdep.when = 'first'); stopifnot(identical(linkroot::use(), 'first'), identical(format(value), 'linked')); options(linkdep.when = 'later'); stopifnot(identical(linkroot::use(), 'first'))";
    fixture.assert_original_behavior(behavior);
    fixture.assert_generated_behavior(behavior);
    fixture.assert_generated_behavior_in_every_state(
        "loadNamespace('linkroot'); options(linkdep.when = 'first'); stopifnot(identical(linkroot::use(), 'first'))",
    );
}

#[test]
fn a_load_hook_that_fails_runs_again_at_the_next_use() {
    let fixture = LinkedFixture::new(
        (
            COUNTED_LOAD,
            ".onLoad <- function(libname, pkgname) if (is.null(getOption('linkdep.ready'))) stop('not ready')\nformat.linkcls <- function(x, ...) 'linked'\nrun <- function() 'ran'\n",
        ),
        (
            "export(use, available)\n",
            "use <- function() linkdep::run()\navailable <- function() requireNamespace('linkdep', quietly = TRUE)\n",
        ),
    );
    assert_success(&fixture.build(), "build a package whose load hook can fail");
    let behavior = "failure <- function() conditionMessage(tryCatch(linkroot::use(), error = identity)); expected <- \".onLoad failed in loadNamespace() for 'linkdep', details:\n  call: fun(libname, pkgname)\n  error: not ready\"; stopifnot(identical(failure(), expected), identical(failure(), expected), !linkroot::available(), identical(format(structure(1, class = 'linkcls')), 'linked')); options(linkdep.ready = TRUE); stopifnot(linkroot::available(), identical(linkroot::use(), 'ran'))";
    fixture.assert_original_behavior(behavior);
    fixture.assert_generated_behavior(behavior);
}

#[test]
fn an_external_package_loads_with_the_linked_package_that_imports_it() {
    let fixture = LinkedFixture::with_external(
        (
            "importFrom(extdep, ready)\nexport(run)\n",
            "run <- function() ready()\n",
        ),
        ("export(ready)\n", "ready <- function() 'external'\n"),
        root_calling_through_the_package_name(),
    );
    fixture.declare_linked_imports("extdep");
    assert_success(
        &fixture.build_with(&["--external", "extdep"]),
        "build an External package that loads on first use",
    );
    let behavior = "loadNamespace('linkroot'); stopifnot(!isNamespaceLoaded('extdep'), identical(linkroot::use(), 'external'), isNamespaceLoaded('extdep'))";
    fixture.assert_original_behavior(behavior);
    fixture.assert_generated_behavior(behavior);
}

#[test]
fn a_package_has_no_exports_while_its_load_hook_runs() {
    let fixture = LinkedFixture::new(
        (
            "export(run, on_ready)\n",
            "state <- new.env()\n.onLoad <- function(libname, pkgname) state$seen <- tryCatch(getOption('linkdep.callback')(), error = conditionMessage)\nrun <- function() state$seen\non_ready <- function() 'exported'\n",
        ),
        (
            "export(use, callback)\n",
            "use <- function() linkdep::run()\ncallback <- function() linkdep::on_ready()\n",
        ),
    );
    assert_success(&fixture.build(), "build a load hook that calls back");
    fixture.assert_original_behavior(REENTERED);
    fixture.assert_generated_behavior(REENTERED);
}

const REENTERED: &str = "options(linkdep.callback = linkroot::callback); stopifnot(identical(linkroot::use(), \"'on_ready' is not an exported object from 'namespace:linkdep'\"), identical(linkroot::callback(), 'exported'))";

#[test]
fn a_load_hook_loads_the_package_it_uses() {
    let fixture = LinkedFixture::with_linked_base(
        (
            "export(ready)\n",
            "state <- new.env()\n.onLoad <- function(libname, pkgname) state$ready <- 'base ready'\nready <- function() state$ready\n",
        ),
        (
            "export(run)\n",
            "state <- new.env()\n.onLoad <- function(libname, pkgname) state$seen <- linkbase::ready()\nrun <- function() state$seen\n",
        ),
        (
            "importFrom(linkdep, run)\nexport(use)\n",
            "use <- function() run()\n",
        ),
    );
    assert_success(
        &fixture.build(),
        "build a load hook that uses another package",
    );
    fixture.assert_behavior("stopifnot(identical(linkroot::use(), 'base ready'))");
}

#[test]
fn a_function_exported_again_loads_the_package_it_is_asked_from() {
    let fixture = LinkedFixture::with_external(
        (
            "importFrom(extdep, ready)\nexport(ready, seen)\nS3method(format, linkcls)\n",
            "state <- new.env()\n.onLoad <- function(libname, pkgname) state$seen <- tryCatch(linkdep::ready(), error = function(e) 'not exported yet')\nformat.linkcls <- function(x, ...) 'linked'\nseen <- function() state$seen\n",
        ),
        ("export(ready)\n", "ready <- function() 'external'\n"),
        (
            "export(use, seen)\n",
            "use <- function() linkdep::ready()\nseen <- function() linkdep::seen()\n",
        ),
    );
    fixture.declare_linked_imports("extdep");
    assert_success(
        &fixture.build_with(&["--external", "extdep"]),
        "build a function that a Linked package exports again",
    );
    let behavior = "value <- structure(1, class = 'linkcls'); stopifnot(identical(linkroot::use(), 'external'), identical(format(value), 'linked'), identical(linkroot::seen(), 'not exported yet'))";
    fixture.assert_original_behavior(behavior);
    fixture.assert_generated_behavior(behavior);
}
