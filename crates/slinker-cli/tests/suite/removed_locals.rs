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
fn a_helper_that_removes_from_the_frame_it_is_given_blocks() {
    let fixture = fixture(
        "fn <- function() 'namespace'\ndrop <- function(frame) rm('fn', envir = frame)\nrun <- function() { fn <- function() 'local'; drop(environment()); fn() }\n",
    );
    let result = fixture.build();
    assert!(
        !result.status.success(),
        "removal through a helper was accepted"
    );
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        stderr.contains("changes its caller's variables"),
        "{stderr}"
    );
}

#[test]
fn a_helper_may_change_an_environment_that_is_not_a_frame() {
    let fixture = fixture(
        r#"
put <- function(store, value) store$value <- value
label <- function(frame, parts) { parts$label <- class(frame); parts$label }
make <- function() { self <- environment(); self$count <- 1; return(self) }
run <- function() {
  store <- new.env()
  put(store, 2)
  counter <- make()
  counter$count <- 3
  list(store$value, counter$count, label(parent.frame(), list()))
}
"#,
    );
    assert_success(&fixture.build(), "build helpers that change no frame");
    fixture.assert_behavior("stopifnot(identical(linkroot::use(), list(2, 3, 'environment')))");
}

#[test]
fn changing_a_callers_variables_blocks() {
    for change in [
        "drop <- function() rm('fn', envir = parent.frame())",
        "drop <- function(frame = parent.frame()) rm('fn', envir = frame)",
        "drop <- function() assign('fn', 'hidden', envir = parent.frame())",
        "drop <- function() { frame <- parent.frame(); frame$fn <- 'hidden' }",
        "drop <- function() { frame <- sys.frame(-1); frame$fn <- 'hidden' }",
        "drop <- function() { frame <- identity(parent.frame()); frame$fn <- 'hidden' }",
        "drop <- function() { held <- list(frame = parent.frame()); held$frame$fn <- 'hidden' }",
        "drop <- function() { put <- function(frame) frame$fn <- 'hidden'; put(parent.frame()) }",
        "put <- function(frame) rm('fn', envir = frame)\ndrop <- function() put(parent.frame())",
        "put <- function(frame) frame$fn <- 'hidden'\ndrop <- function() put(parent.frame())",
        "put <- function(frame) frame[['fn']] <- 'hidden'\npass <- function(to) put(to)\ndrop <- function() pass(parent.frame())",
        "put <- function(frame) frame$fn <- 'hidden'\npass <- function(...) put(...)\ndrop <- function() pass(parent.frame())",
        "put <- function(frame) frame$fn <- 'hidden'\ndrop <- function(frame = parent.frame()) put(frame)",
        "put <- function(name, frame) rm(list = name, envir = frame)\ndrop <- function() put(frame = parent.frame(), 'fn')",
        "put <- function(held) held$e$fn <- 'hidden'\ndrop <- function() put(list(e = parent.frame()))",
        "pack <- function(frame) list(e = frame)\ndrop <- function() { held <- pack(parent.frame()); held$e$fn <- 'hidden' }",
        "above <- function() parent.frame(2)\ndrop <- function() { frame <- above(); frame$fn <- 'hidden' }",
        "same <- function(frame) frame\ndrop <- function() { frame <- same(parent.frame()); frame$fn <- 'hidden' }",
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

#[test]
fn handing_a_callers_frame_to_an_unidentified_function_blocks() {
    for change in [
        "drop <- function(change = put) change(parent.frame())",
        "drop <- function() do.call(put, list(parent.frame()))",
        "drop <- function(change = put) change(list(e = parent.frame()))",
        "drop <- function() do.call(rm, list('fn', envir = parent.frame()))",
        "drop <- function() lapply('fn', put, frame = parent.frame())",
    ] {
        let fixture = fixture(&format!(
            "fn <- function(x) 'namespace'\nput <- function(frame, name) frame$fn <- 'hidden'\n{change}\nrun <- function() {{ fn <- function(x) 'local'; drop(); fn(1) }}\n"
        ));
        let result = fixture.build();
        assert!(!result.status.success(), "{change} was accepted");
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(
            stderr.contains("to a function slinker cannot identify"),
            "{stderr}"
        );
    }
}

#[test]
fn handing_its_own_frame_to_an_unidentified_function_blocks() {
    for run in [
        "function(change = put) { fn <- function(x) 'local'; change(environment()); fn(1) }",
        "function(change = put_held) { fn <- function(x) 'local'; change(list(e = environment())); fn(1) }",
        "function(change = put) { fn <- function(x) 'local'; change(structure(environment(), note = 1)); fn(1) }",
        "function(change = put_held) { fn <- function(x) 'local'; held <- list(); held$e <- environment(); change(held); fn(1) }",
        "function(change = put) { fn <- function(x) 'local'; for (frame in list(environment())) change(frame); fn(1) }",
        "function() { fn <- function(x) 'local'; changes$put(environment()); fn(1) }",
        "function() { fn <- function(x) 'local'; pick()(environment()); fn(1) }",
        "function() { fn <- function(x) 'local'; lapply(list(environment()), put); fn(1) }",
        "function() { fn <- function(x) 'local'; apply(matrix(1), 1, function(value, frame) frame$fn <- 'hidden', frame = environment()); fn(1) }",
    ] {
        let fixture = fixture(&format!(
            "fn <- function(x) 'namespace'\nput <- function(frame) frame$fn <- 'hidden'\nput_held <- function(held) held$e$fn <- 'hidden'\nchanges <- list(put = put)\npick <- function() put\nrun <- {run}\n"
        ));
        let result = fixture.build();
        assert!(!result.status.success(), "{run} was accepted");
        assert!(!fixture.output().exists());
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(
            stderr.contains("to a function slinker cannot identify"),
            "{stderr}"
        );
        fixture.assert_original_behavior("stopifnot(identical(linkroot::use(), 'namespace'))");
    }
}

#[test]
fn a_frame_that_passes_through_a_base_function_is_followed() {
    for frame in [
        "{ me <- environment(); mget('me')[[1]] }",
        "sys.frames()[[sys.nframe()]]",
        "rep(list(environment()), 2)[[2]]",
        "ifelse(TRUE, list(environment()), 1)[[1]]",
        "lapply(list(environment()), identity)[[1]]",
        "evalq(environment())",
        "attr(y ~ x, '.Environment')",
        "parent.env(new.env())",
        "(function() parent.env(environment()))()",
        "utils::head(list(environment()), 1)[[1]]",
    ] {
        let fixture = fixture(&format!(
            "fn <- function(x) 'namespace'\nput <- function(frame) frame$fn <- 'hidden'\nrun <- function() {{ fn <- function(x) 'local'; frame <- {frame}; put(frame); fn(1) }}\n"
        ));
        let result = fixture.build();
        assert!(!result.status.success(), "{frame} was accepted");
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(
            stderr.contains("changes its caller's variables"),
            "{frame}: {stderr}"
        );
        fixture.assert_original_behavior("stopifnot(identical(linkroot::use(), 'namespace'))");
    }
}

#[test]
fn a_method_or_operator_that_changes_the_frame_it_is_given_blocks() {
    for (change, call) in [
        (
            "put <- function(frame) UseMethod('put')\nput.default <- function(frame) frame$fn <- 'hidden'",
            "put(environment())",
        ),
        (
            "`%put%` <- function(frame, value) frame$fn <- value",
            "environment() %put% 'hidden'",
        ),
    ] {
        let fixture = fixture(&format!(
            "fn <- function(x) 'namespace'\n{change}\nrun <- function() {{ fn <- function(x) 'local'; {call}; fn(1) }}\n"
        ));
        let result = fixture.build();
        assert!(!result.status.success(), "{change} was accepted");
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(
            stderr.contains("changes its caller's variables"),
            "{stderr}"
        );
    }
}

#[test]
fn a_local_function_overwritten_through_its_frame_uncovers_the_namespace_binding() {
    let fixture = fixture(
        r#"
fn <- function() "namespace"
named <- function() { fn <- function() "local"; assign("fn", 1); fn() }
framed <- function() { fn <- function() "local"; assign("fn", 1, envir = environment()); fn() }
applied <- function() { fn <- function() "local"; lapply("fn", assign, value = 1, envir = environment()); fn() }
held <- function() { fn <- function() "local"; self <- environment(); self$fn <- 1; fn() }
nested <- function() { fn <- function() "local"; self <- environment(); (function() self[["fn"]] <- 1)(); fn() }
other <- function() { fn <- function() "local"; assign("value", 1); fn() }
run <- function() c(named(), framed(), applied(), held(), nested(), other())
"#,
    );
    assert_success(&fixture.build(), "build overwritten local functions");
    fixture
        .assert_behavior("stopifnot(identical(linkroot::use(), c(rep('namespace', 5), 'local')))");
}

#[test]
fn a_frame_default_that_no_caller_uses_builds() {
    let linked = |call: &str| {
        fixture(&format!(
            "render <- function(change, data = parent.frame()) change(data)\nset <- function(..., .in = parent.frame()) {{ parts <- list(...); parts$where <- class(.in); parts }}\nkeep <- function(...) set(..., .in = parent.frame())\nrun <- function() {{ value <- 2; list(keep(a = 1), {call}) }}\n"
        ))
    };
    let given = linked("render(function(data) data$value, list(value = 1))");
    assert_success(&given.build(), "build a default that is always replaced");
    given.assert_behavior(
        "stopifnot(identical(linkroot::use(), list(list(a = 1, where = 'environment'), 1)))",
    );
    let result = linked("render(function(data) data$value)").build();
    assert!(
        !result.status.success(),
        "a used frame default was accepted"
    );
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        stderr.contains("to a function slinker cannot identify"),
        "{stderr}"
    );
}
