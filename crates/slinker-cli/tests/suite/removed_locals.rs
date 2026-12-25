use crate::common::{LinkedFixture, assert_success};

fn fixture(linked: &str) -> LinkedFixture {
    LinkedFixture::new(
        ("export(run)\n", linked),
        ("export(use)\n", "use <- function(...) linkdep::run(...)\n"),
    )
}

#[test]
fn a_removed_local_uncovers_the_namespace_binding() {
    let fixture = fixture(
        r#"
called <- function() "namespace"
value <- "namespace"
listed <- "namespace"
looped <- "namespace"
run <- function() {
  called <- function() "local"
  value <- "local"
  listed <- "local"
  rm(called, "value")
  rm(list = c("listed"))
  seen <- character()
  for (turn in 1:2) {
    if (turn == 1) looped <- "local"
    seen <- c(seen, looped)
    if (turn == 1) rm(looped)
  }
  c(called(), value, listed, seen)
}
"#,
    );
    assert_success(&fixture.build(), "build removed locals");
    fixture.assert_behavior(
        "stopifnot(identical(linkroot::use(), c('namespace', 'namespace', 'namespace', 'local', 'namespace')))",
    );
}

#[test]
fn every_spelling_of_a_removal_uncovers_the_namespace_binding() {
    let removals = [
        "e <- environment(); rm('NAME', envir = e)",
        "rm('NAME', envir = sys.frame(sys.nframe()))",
        "rm('NAME', pos = environment())",
        "rm('NAME', pos = -1)",
        "g <- function() rm(NAME, inherits = TRUE); g()",
        "r <- rm; r(NAME)",
        "r <- base::remove; r(NAME)",
        "do.call(rm, list('NAME'))",
        "do.call('rm', list(list = 'NAME', envir = environment()))",
    ];
    let mut linked = String::new();
    let mut calls = Vec::new();
    for (index, removal) in removals.iter().enumerate() {
        let name = format!("fn{index}");
        let removal = removal.replace("NAME", &name);
        linked.push_str(&format!(
            "{name} <- function() 'namespace'\nrun{index} <- function() {{ {name} <- function() 'local'; {removal}; {name}() }}\n"
        ));
        calls.push(format!("run{index}()"));
    }
    linked.push_str(
        "late <- function() 'namespace'\nmake <- function() { late <- function() 'local'; on.exit(rm(late)); function() late() }\n",
    );
    calls.push("make()()".to_owned());
    linked.push_str(&format!("run <- function() c({})\n", calls.join(", ")));
    let fixture = fixture(&linked);
    assert_success(&fixture.build(), "build every removal");
    fixture.assert_behavior(&format!(
        "stopifnot(identical(linkroot::use(), rep('namespace', {})))",
        calls.len()
    ));
}

#[test]
fn a_removed_local_uncovers_an_imported_binding() {
    let fixture = LinkedFixture::new(
        ("export(shared)\n", "shared <- function() 'imported'\n"),
        (
            "importFrom(linkdep, shared)\nexport(use)\n",
            "use <- function() {\n  shared <- function() 'local'\n  rm(shared)\n  tryCatch(shared(), error = function(e) 'removed')\n}\n",
        ),
    );
    assert_success(&fixture.build(), "build an uncovered import");
    fixture.assert_behavior("stopifnot(identical(linkroot::use(), 'imported'))");
}

#[test]
fn removing_a_computed_local_name_blocks() {
    let fixture = fixture(
        "value <- 'namespace'\nrun <- function(name) { value <- 'local'; rm(list = name); value }\n",
    );
    let result = fixture.build();
    assert!(!result.status.success());
    assert!(!fixture.output().exists());
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        stderr.contains("removes local names computed at run time"),
        "{stderr}"
    );
}

#[test]
fn removing_a_computed_name_from_another_environment_builds() {
    let fixture = fixture(
        "store <- new.env()\nrun <- function(name) { assign('kept', 1, envir = store); rm(list = name, envir = store); length(ls(store)) }\n",
    );
    assert_success(&fixture.build(), "build removal from a private environment");
    fixture.assert_behavior("stopifnot(identical(linkroot::use('kept'), 0L))");
}

#[test]
fn changing_a_callers_variables_blocks() {
    for change in [
        "drop <- function() rm('fn', envir = parent.frame())",
        "drop <- function(frame = parent.frame()) rm('fn', envir = frame)",
        "drop <- function() assign('fn', 'hidden', envir = parent.frame())",
        "drop <- function() { frame <- parent.frame(); frame$fn <- 'hidden' }",
    ] {
        let fixture = fixture(&format!(
            "fn <- function(x) 'namespace'\nhidden <- function(x) 'hidden'\n{change}\nrun <- function() {{ fn <- function(x) 'local'; drop(); lapply(1, fn)[[1]] }}\n"
        ));
        let result = fixture.build();
        assert!(!result.status.success(), "{change} was accepted");
        assert!(!fixture.output().exists());
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(
            stderr.contains("changes its caller's variables"),
            "{stderr}"
        );
    }
}
