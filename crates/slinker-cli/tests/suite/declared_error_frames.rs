use crate::common::{LinkedFixture, assert_success};

fn linked(code: &str) -> LinkedFixture {
    LinkedFixture::new(
        (
            "export(run)\n",
            &format!("hidden <- function() 'hidden'\n{code}\n"),
        ),
        ("export(use)\n", "use <- function(...) linkdep::run(...)\n"),
    )
}

const DESCRIBE: &str = r#"
describe <- function(i, name) {
  DECLARE
  space <- topenv(environment(sys.function(i)))
  label <- environmentName(space)
  known <- label %in% loadedNamespaces() && exists(name, envir = asNamespace(label), inherits = FALSE)
  paste(name, if (known) "is known" else "is local")
}
fail <- function(i) stop(structure(class = c("described", "error", "condition"), list(message = "failed", call = NULL, trace = describe(i, "run"))))
run <- function(i) tryCatch(fail(i), described = function(error) list(conditionMessage(error), is.character(error$trace)))
"#;

#[test]
fn frames_used_only_in_error_messages_build() {
    let declared = linked(&DESCRIBE.replace(
        "DECLARE",
        "declare(slinker(i = used_only_in_error_messages()))",
    ));
    assert_success(&declared.build(), "build a declared error description");
    declared.assert_behavior("stopifnot(identical(linkroot::use(1L), list('failed', TRUE)))");
    let undeclared = linked(&DESCRIBE.replace("DECLARE", ""));
    assert!(!undeclared.build().status.success());
    assert!(!undeclared.output().exists());
}

#[test]
fn a_declaration_covers_only_its_own_function() {
    let fixture = linked(&format!(
        "{}\nother <- function(name) get(name)\nlookup <- function(i) other('hidden')\n",
        DESCRIBE
            .replace(
                "DECLARE",
                "declare(slinker(i = used_only_in_error_messages()))"
            )
            .replace("describe(i, \"run\")", "{ other(i); describe(i, \"run\") }")
    ));
    let result = fixture.build();
    assert!(!result.status.success());
    assert!(!fixture.output().exists());
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("linkdep::other"), "{stderr}");
}

#[test]
fn a_declaration_about_error_messages_takes_no_arguments() {
    let fixture = linked(
        "run <- function(frame) { declare(slinker(frame = used_only_in_error_messages(frame))); frame }",
    );
    let result = fixture.build();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("declaration for `frame` must be"));
}
