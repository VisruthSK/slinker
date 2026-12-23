use crate::common::{LinkedFixture, assert_success};

fn fixture(namespace: &str, code: &str, hook: &str) -> LinkedFixture {
    LinkedFixture::new(
        (
            &format!("export(run)\n{namespace}"),
            &format!(
                "{code}\n.onLoad <- function(libname, pkgname) {{ {hook} }}\nrun <- function() 1L\n"
            ),
        ),
        (
            "importFrom(linkdep, run)\nexport(use)\n",
            "use <- function() run()\n",
        ),
    )
}

fn assert_blocks(namespace: &str, code: &str, hook: &str) {
    let fixture = fixture(namespace, code, hook);
    let result = fixture.build();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success(), "{hook} was accepted");
    assert!(!fixture.output().exists());
    assert!(
        stderr.contains("Linked load hook runs `cat`"),
        "{hook}: {stderr}"
    );
}

const NAMESPACE: &str = "S3method(as.list, noisy)\n";
const METHOD: &str = "as.list.noisy <- function(x, ...) { cat('ran\\n'); unclass(x) }";

#[test]
fn a_hook_that_never_mentions_its_namespace_runs_registered_methods() {
    assert_blocks(
        NAMESPACE,
        METHOD,
        "sapply(structure(list(1), class = 'noisy'), identity)",
    );
}

#[test]
fn a_hook_that_makes_no_object_of_the_class_does_not_run_the_method() {
    let fixture = fixture(
        NAMESPACE,
        METHOD,
        "sapply(list(1), identity); asNamespace(pkgname)",
    );
    assert_success(&fixture.build(), "build");
    fixture.assert_behavior("stopifnot(identical(linkroot::use(), 1L))");
}
