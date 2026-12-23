use crate::common::{LinkedFixture, assert_success};

const SETTER: &str = r#"
state <- new.env()
show <- function(x) paste('shown', helper(x))
helper <- function(x) toupper(x)
.onLoad <- function(libname, pkgname) {
    state$loaded <- TRUE
    if (is.null(getOption('reader.handler_message'))) {
        options(reader.handler_message = show)
    }
}
run <- function() state$loaded
"#;

const READER: &str = r#"
handle <- function(class) {
    option <- paste0('reader.handler_', class)
    handler <- getOption(option)
    if (is.null(handler)) 'unhandled' else handler('x')
}
"#;

const FLAG: [&str; 2] = ["--private-option", "linkdep::reader.handler_message"];

fn linked() -> (&'static str, &'static str) {
    ("export(run)\n", SETTER)
}

#[test]
fn an_option_nothing_linked_reads_is_dropped_with_its_value() {
    let fixture = LinkedFixture::new(
        linked(),
        (
            "importFrom(linkdep, run)\nexport(use)\n",
            "use <- function() run()\n",
        ),
    );
    assert_success(&fixture.build_with(&FLAG), "build");
    let code = fixture.generated_code();
    assert!(!code.contains("toupper"), "{code}");
    fixture.assert_behavior("stopifnot(isTRUE(linkroot::use()))");
    fixture.assert_generated_behavior(
        "linkroot::use(); stopifnot(is.null(getOption('reader.handler_message')))",
    );
}

#[test]
fn an_option_linked_code_reads_becomes_private() {
    let fixture = LinkedFixture::new(
        linked(),
        (
            "importFrom(linkdep, run)\nexport(use, handle)\n",
            &format!("use <- function() run()\n{READER}"),
        ),
    );
    assert_success(&fixture.build_with(&FLAG), "build");
    fixture.assert_behavior(
        "stopifnot(identical(linkroot::handle('message'), 'shown X'), identical(linkroot::handle('other'), 'unhandled'))",
    );
    fixture.assert_behavior(
        "options(reader.handler_message = function(x) 'mine'); stopifnot(identical(linkroot::handle('message'), 'mine'))",
    );
    fixture.assert_generated_behavior(
        "linkroot::use(); stopifnot(is.null(getOption('reader.handler_message')))",
    );
}

#[test]
fn an_option_stays_as_written_when_a_package_is_external() {
    let fixture = LinkedFixture::with_external(
        linked(),
        ("export(handle)\n", READER),
        (
            "importFrom(linkdep, run)\nimportFrom(extdep, handle)\nexport(use)\n",
            "use <- function() { run(); handle('message') }\n",
        ),
    );
    assert_success(
        &fixture.build_with(&[FLAG[0], FLAG[1], "--external", "extdep"]),
        "build",
    );
    fixture.assert_behavior("stopifnot(identical(linkroot::use(), 'shown X'))");
}

#[test]
fn an_option_needs_a_matching_declaration() {
    let fixture = LinkedFixture::new(
        linked(),
        (
            "importFrom(linkdep, run)\nexport(use)\n",
            "use <- function() run()\n",
        ),
    );
    let result = fixture.build();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success());
    assert!(
        stderr.contains("Linked load hook runs `options`"),
        "{stderr}"
    );
    let result = fixture.build_with(&["--private-option", "linkdep::reader.other"]);
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success());
    assert!(!fixture.output().exists());
    assert!(
        stderr.contains("--private-option linkdep::reader.other matches no statement"),
        "{stderr}"
    );
}

fn reads_through_a_parameter(code: &str) -> LinkedFixture {
    LinkedFixture::new(
        (
            "export(run)\n",
            &format!("{SETTER}\nrun <- function(name = 'none') pick(name)\n{code}\n"),
        ),
        (
            "importFrom(linkdep, run)\nexport(use)\n",
            "use <- function(name) run(name)\n",
        ),
    )
}

#[test]
fn an_option_is_dropped_when_every_caller_passes_another_fixed_name() {
    let fixture = reads_through_a_parameter(
        "read <- function(option) getOption(option, 'unset')\nforward <- function(which) read(which)\npick <- function(name) c(read('reader.theme'), forward('reader.size'))",
    );
    assert_success(&fixture.build_with(&FLAG), "build");
    let code = fixture.generated_code();
    assert!(!code.contains("toupper"), "{code}");
    fixture.assert_behavior(
        "options(reader.theme = 'dark'); stopifnot(identical(linkroot::use('x'), c('dark', 'unset')))",
    );
}

#[test]
fn an_option_is_kept_when_a_caller_may_pass_its_name() {
    for code in [
        "read <- function(option) getOption(option)\npick <- function(name) { read('reader.theme'); read('reader.handler_message')('x') }",
        "read <- function(option) getOption(option)\npick <- function(name) { read('reader.theme'); read(paste0('reader.', 'handler_message'))('x') }",
        "read <- function(option) getOption(option)\npick <- function(name) { read('reader.theme'); lapply('reader.handler_message', read)[[1]]('x') }",
        "read <- function(option) { option <- sub('theme', 'handler_message', option); getOption(option) }\npick <- function(name) read('reader.theme')('x')",
        "read <- function(option = 'reader.handler_message') getOption(option)\npick <- function(name) { read('reader.theme'); read()('x') }",
    ] {
        let fixture = reads_through_a_parameter(code);
        assert_success(&fixture.build_with(&FLAG), code);
        assert!(fixture.generated_code().contains("toupper"), "{code}");
        fixture.assert_behavior("stopifnot(identical(linkroot::use('x'), 'shown X'))");
    }
}
