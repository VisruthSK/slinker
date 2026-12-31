use crate::common::{LinkedFixture, assert_success};

const INSTALLED: &str = r#"
installed <- function(pkg) {
  on_disk(pkg) && requireNamespace(pkg, quietly = TRUE) && environmentIsLocked(asNamespace(pkg))
}
on_disk <- function(pkg) folder(pkg) != ""
folder <- function(pkg) {
  if (isNamespaceLoaded(pkg)) {
    return(.getNamespaceInfo(asNamespace(pkg), "path"))
  }
  for (path in file.path(.libPaths(), pkg)) {
    if (file.exists(path)) {
      return(path)
    }
  }
  ""
}
"#;

const QUESTIONS: &str = r#"
loadable <- function(pkg) requireNamespace(pkg, quietly = TRUE)
loaded <- function(pkg) isNamespaceLoaded(pkg)
version <- function(pkg) as.character(utils::packageVersion(pkg))
"#;

const ROOT: (&str, &str) = (
    "importFrom(linkdep, installed, loadable, loaded, version)\nexport(ask)\n",
    "ask <- function(pkg) list(installed(pkg), loadable(pkg), loaded(pkg), version(pkg))\n",
);

const EXPORTS: &str = "export(installed, loadable, loaded, version)\n";

fn fixture() -> LinkedFixture {
    LinkedFixture::new((EXPORTS, &format!("{INSTALLED}{QUESTIONS}")), ROOT)
}

#[test]
fn a_package_named_while_running_is_answered_by_the_linked_copy() {
    let fixture = fixture();
    assert_success(&fixture.build(), "build");
    fixture.assert_behavior(
        "ask <- linkroot::ask; stopifnot(
           identical(ask('linkdep'), list(TRUE, TRUE, TRUE, '1.0.0')),
           identical(ask('stats')[1:3], list(TRUE, TRUE, TRUE)),
           identical(ask('stats')[[4]], as.character(utils::packageVersion('stats')))
         );
         message <- tryCatch(ask('slinkerabsent'), error = conditionMessage);
         stopifnot(grepl('slinkerabsent', message))",
    );
}

#[test]
fn another_installed_version_does_not_change_the_answers() {
    let fixture = fixture();
    assert_success(&fixture.build(), "build");
    for setup in ["", "loadNamespace('linkdep'); "] {
        fixture.assert_generated_behavior_beside_version(
            "9.9.9",
            &format!(
                "{setup}stopifnot(utils::packageVersion('linkdep') == '9.9.9', identical(linkroot::ask('linkdep'), list(TRUE, TRUE, TRUE, '1.0.0')))"
            ),
        );
    }
}

#[test]
fn asking_about_a_package_that_is_not_linked_loads_it_beside_the_linked_copy() {
    let fixture = fixture();
    assert_success(&fixture.build(), "build");
    let other = (
        "import(linkdep)\nexport(other)\n",
        "other <- function() installed('linkdep')\n",
    );
    fixture.assert_generated_behavior_beside_linked(
        "otherdep",
        other,
        "ask <- linkroot::ask;
         before <- ask('linkdep');
         stopifnot(!isNamespaceLoaded('linkdep'));
         stopifnot(identical(ask('otherdep')[1:3], list(TRUE, TRUE, TRUE)));
         stopifnot(isNamespaceLoaded('linkdep'), otherdep::other());
         stopifnot(identical(ask('linkdep'), before), identical(before, list(TRUE, TRUE, TRUE, '1.0.0')))",
    );
}

#[test]
fn a_linked_package_that_may_not_be_loaded_yet_blocks_the_question() {
    let fixture = LinkedFixture::with_linked_base(
        ("export(base_value)\n", "base_value <- function() 'base'\n"),
        (
            "export(loaded, later)\n",
            "loaded <- function(pkg) isNamespaceLoaded(pkg)\nlater <- function() linkbase::base_value()\n",
        ),
        (
            "importFrom(linkdep, loaded, later)\nexport(ask)\n",
            "ask <- function(pkg) if (nzchar(pkg)) loaded(pkg) else later()\n",
        ),
    );
    let result = fixture.build();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success(), "the question was accepted");
    assert!(stderr.contains("isNamespaceLoaded()"), "{stderr}");
    assert!(!fixture.output().exists());
}

#[test]
fn a_required_package_that_is_left_out_blocks_the_question() {
    let asks = (
        "export(can)\n",
        "can <- function(pkg) requireNamespace(pkg, quietly = TRUE)\n",
    );
    let root = (
        "importFrom(linkdep, can)\nexport(ask)\n",
        "ask <- function(pkg) can(pkg)\n",
    );
    let unused = ("export(unused)\n", "unused <- function() 1\n");
    for (fixture, left_out) in [
        (LinkedFixture::with_external(asks, unused, root), "extdep"),
        (
            LinkedFixture::with_linked_base(unused, asks, root),
            "linkbase",
        ),
    ] {
        let result = fixture.build();
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(!result.status.success(), "{left_out} was left out");
        assert!(
            stderr.contains(&format!("can name `{left_out}`")),
            "{stderr}"
        );
        assert!(!fixture.output().exists());
    }
}

#[test]
fn code_that_goes_on_to_use_the_package_blocks() {
    for code in [
        "installed <- function(pkg) asNamespace(pkg)",
        "installed <- function(pkg) if (requireNamespace(pkg)) getExportedValue(pkg, 'f')()",
        "installed <- function(pkg) requireNamespace(pkg, lib.loc = 'elsewhere')",
        "installed <- function(...) requireNamespace(...)",
        "installed <- function(pkg) .getNamespaceInfo(asNamespace(pkg), 'path')",
        "installed <- function(pkg) file.exists(file.path(.libPaths(), pkg))",
        "installed <- function(pkg) (function() return(.getNamespaceInfo(asNamespace(pkg), 'path')))()",
        "installed <- function(pkg) { if (isNamespaceLoaded(pkg)) return(TRUE); pkg <- 'linkdep'; file.exists(file.path(.libPaths(), pkg)) }",
        "installed <- function(pkg) { if (isNamespaceLoaded(pkg)) return(TRUE); .libPaths() }",
        "installed <- function(pkg, other) { if (isNamespaceLoaded(pkg)) return(TRUE); file.exists(file.path(.libPaths(), other)) }",
    ] {
        let fixture = LinkedFixture::new((EXPORTS, &format!("{code}\n{QUESTIONS}")), ROOT);
        assert!(!fixture.build().status.success(), "{code} was accepted");
        assert!(!fixture.output().exists());
    }
}
