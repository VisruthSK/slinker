use crate::common::{LinkedFixture, assert_success, library_with};

const EXTERNAL: &[&str] = &["--external", "extdep"];
const LABEL: &str = "label <- function(x) paste0('<', x, '>')\n";
const FRAMES: &str = r#"
above <- function(n = 1) parent.frame(n + 1)
above_two <- function(n = 1) above(n + 1)
here <- function() parent.frame()
look <- function(name, env) get(name, envir = env)
"#;

fn fixture(external: &str, linked: &str) -> LinkedFixture {
    let namespace = if external.contains("find.default <-") {
        "export(find)\nS3method(find, default)\n"
    } else {
        "export(find)\n"
    };
    let fixture = LinkedFixture::with_external(
        (
            "export(run)\n",
            &format!("{LABEL}run <- function(v) {linked}\n"),
        ),
        (namespace, &format!("{FRAMES}{external}\n")),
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
        let result = fixture.build_with(EXTERNAL);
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
        "find <- function(name) { shout <- toupper; list(look('shout', here())(name), look('shout', above(0))(name)) }",
        "label(extdep::find(v)[[1]])",
    );
    assert_success(&fixture.build_with(EXTERNAL), "build");
    fixture.assert_behavior("stopifnot(identical(linkroot::use('a'), '<A>'))");
}

#[test]
fn an_external_function_that_reaches_its_caller_blocks_when_used_as_a_value() {
    for linked in [
        "lapply('label', extdep::find)[[1]](v)",
        "do.call(extdep::find, list('label'))(v)",
        "{ found <- extdep::find; found('label')(v) }",
        "(extdep::find)('label')(v)",
        "getExportedValue('extdep', 'find')('label')(v)",
        "asNamespace('extdep')$find('label')(v)",
    ] {
        let fixture = fixture("find <- function(name) look(name, above())", linked);
        let result = fixture.build_with(EXTERNAL);
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(!result.status.success(), "accepted: {linked}");
        assert!(
            stderr.contains("may observe its caller frame"),
            "{linked}: {stderr}"
        );
    }
}

#[test]
fn an_external_function_that_never_reaches_its_caller_is_accepted_as_a_value() {
    let fixture = fixture(
        "find <- function(name) toupper(name)",
        "label(lapply(v, extdep::find)[[1]])",
    );
    assert_success(&fixture.build_with(EXTERNAL), "build");
    fixture.assert_behavior("stopifnot(identical(linkroot::use('a'), '<A>'))");
}

#[test]
fn rlang_functions_that_reach_their_caller_block() {
    let library = library_with("rlang");
    let library = library.to_str().expect("library path");
    for (linked, function) in [
        (
            ".__rlang_use_cli__. <- c(format = TRUE, inline = FALSE)\nrun <- function(v) tryCatch(rlang::warn(c('Note.', i = 'Hint.')), warning = conditionMessage)\n",
            "warn",
        ),
        (
            "label <- function(x) paste0('<', x, '>')\nrun <- function(v) rlang::env_get(rlang::fn_env(rlang::caller_fn(0)), 'label')(v)\n",
            "caller_fn",
        ),
    ] {
        let fixture = LinkedFixture::new(
            ("export(run)\n", linked),
            (
                "importFrom(linkdep, run)\nexport(use)\n",
                "use <- function(v) run(v)\n",
            ),
        );
        fixture.declare_linked_imports("rlang");
        let result = fixture.build_with(&["--external", "rlang", "--lib", library]);
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(!result.status.success(), "accepted: {linked}");
        assert!(
            stderr.contains(&format!(
                "External `rlang::{function}` may observe its caller frame"
            )),
            "{function}: {stderr}"
        );
    }
}

#[test]
fn an_external_binding_created_when_its_package_loads_blocks() {
    let fixture = fixture(
        ".onLoad <- function(libname, pkgname) assign('find', function(name) get(name, envir = parent.frame()), envir = topenv())",
        "extdep::find('label')(v)",
    );
    let result = fixture.build_with(EXTERNAL);
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success(), "accepted");
    assert!(
        stderr.contains("External `extdep::find` may observe its caller frame"),
        "{stderr}"
    );
}

#[test]
fn an_external_generic_whose_methods_never_reach_the_caller_builds() {
    let fixture = fixture(
        "find <- function(name) UseMethod('find')\nfind.default <- function(name) toupper(name)",
        "label(base::identity(extdep::find(v)))",
    );
    assert_success(&fixture.build_with(EXTERNAL), "build");
    fixture.assert_behavior("stopifnot(identical(linkroot::use('a'), '<A>'))");
}
