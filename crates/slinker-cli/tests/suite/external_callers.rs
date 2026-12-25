use crate::common::{LinkedFixture, assert_success};

const LABEL: &str = "label <- function(x) paste0('<', x, '>')\n";
const FRAMES: &str = r#"
above <- function(n = 1) parent.frame(n + 1)
above_two <- function(n = 1) above(n + 1)
here <- function() parent.frame()
look <- function(name, env) get(name, envir = env)
"#;

fn fixture(external: &str, linked: &str) -> LinkedFixture {
    let fixture = LinkedFixture::with_external(
        (
            "export(run)\n",
            &format!("{LABEL}run <- function(v) {linked}\n"),
        ),
        ("export(find)\n", &format!("{FRAMES}{external}\n")),
        (
            "importFrom(linkdep, run)\nexport(use)\n",
            "use <- function(v) run(v)\n",
        ),
    );
    fixture.declare_linked_imports("extdep");
    fixture
}

#[test]
fn an_external_function_that_reaches_its_caller_through_a_helper_blocks() {
    for external in [
        "find <- function(name) look(name, above())",
        "find <- function(name, env = above()) look(name, env)",
        "find <- function(name) look(name, above_two())",
        "find <- function(name, n = 1) look(name, above(n))",
        "find <- function(name) { n <- 1; look(name, above(n)) }",
        "find <- function(name) look(name, do.call(above, list(2)))",
        "find <- function(name) eval.parent(as.name(name))",
        "find <- function(name) match.fun(name)",
        "find <- function(name) UseMethod('find')\nfind.default <- function(name) look(name, above())",
        "find <- local({ up <- function() parent.frame(2); function(name) look(name, up()) })",
    ] {
        let fixture = fixture(external, "extdep::find('label')(v)");
        let result = fixture.build();
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(!result.status.success(), "accepted: {external}");
        assert!(
            stderr.contains("External `extdep::find` may observe its caller frame"),
            "{external}: {stderr}"
        );
    }
}

#[test]
fn an_external_function_whose_helpers_see_only_its_own_frame_builds() {
    let fixture = fixture(
        "own <- function(env = here()) env\nfind <- function(name) { shout <- toupper; list(look('shout', own())(name), look('shout', above(0))(name)) }",
        "label(extdep::find(v)[[1]])",
    );
    assert_success(&fixture.build(), "build");
    fixture.assert_behavior("stopifnot(identical(linkroot::use('a'), '<A>'))");
}
