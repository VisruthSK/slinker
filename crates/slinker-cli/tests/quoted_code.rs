mod common;

use common::{LinkedFixture, assert_success};

#[test]
fn functions_named_by_quoted_code_survive() {
    let fixture = LinkedFixture::new(
        (
            "export(run)\n",
            r#"
            quoted <- function() inner()
            inner <- function() 'quoted'
            called <- function(x) paste('called', x)
            symbol <- function() 'symbol'
            substituted <- function() 'substituted'
            partial <- function(x) paste('partial', x)
            identity_of <- function(x) x
            run <- function() {
                value <- 'hole'
                c(
                    do.call(identity_of, list(quote(quoted()))),
                    do.call("identity_of", list(call("called", "x"))),
                    do.call(identity_of, list(as.call(list(as.name("symbol"))))),
                    do.call(identity_of, list(as.call(list(as.symbol("symbol"))))),
                    do.call(identity_of, list(substitute(substituted()))),
                    do.call(identity_of, list(bquote(partial(.(value)))))
                )
            }
            "#,
        ),
        (
            "export(use)\n",
            r#"
            same <- function(x) x
            use <- function() c(linkdep::run(), do.call(same, list(quote(tools::toTitleCase('external')))))
            "#,
        ),
    );
    assert_success(&fixture.build(), "build");
    fixture.assert_behavior(
        "stopifnot(identical(linkroot::use(), c('quoted', 'called x', 'symbol', 'symbol', 'substituted', 'partial hole', 'External')))",
    );
}

#[test]
fn quoted_code_that_needs_the_original_package_blocks() {
    let fixture = LinkedFixture::new(
        ("export(run)\n", "run <- function() 'run'\n"),
        (
            "export(use)\n",
            "same <- function(x) x\nuse <- function() do.call(same, list(quote(linkdep::run())))\n",
        ),
    );
    let result = fixture.build();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success());
    assert!(!fixture.output().exists());
    assert!(
        stderr.contains("quoted code names `linkdep::run`"),
        "{stderr}"
    );
}
