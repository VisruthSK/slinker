use crate::common::{LinkedFixture, assert_success};

fn fixture(hook: &str) -> LinkedFixture {
    LinkedFixture::new(
        (
            "export(run)\n",
            &format!(
                "state <- new.env()\nanchor <- function() NULL\nannounce <- function() {{ cat('announced\\n'); 'announced' }}\n.onLoad <- function(libname, pkgname) {{ {hook} }}\nrun <- function() c(state$option, state$variable, state$directory, status)\n"
            ),
        ),
        (
            "importFrom(linkdep, run)\nexport(use)\n",
            "use <- function() run()\n",
        ),
    )
}

fn problem(hook: &str, operation: &str) -> Option<String> {
    let fixture = fixture(hook);
    let result = fixture.build();
    let stderr = String::from_utf8_lossy(&result.stderr);
    if result.status.success() || fixture.output().exists() {
        Some(format!("{hook} was accepted"))
    } else if stderr.contains(&format!("Linked load hook runs `{operation}`")) {
        None
    } else {
        Some(format!("{hook}: {stderr}"))
    }
}

fn assert_blocks(hook: &str, operation: &str) {
    assert_eq!(problem(hook, operation), None);
}

fn assert_each_blocks(hooks: &[(&str, &str)]) {
    let problems = hooks
        .iter()
        .filter_map(|(hook, operation)| problem(hook, operation))
        .collect::<Vec<_>>();
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn a_load_hook_may_read_settings_and_store_functions() {
    let fixture = fixture(
        r#"
        state$option <- getOption('slinker.hook', 'no option')
        state$variable <- Sys.getenv('SLINKER_HOOK', 'no variable')
        state$directory <- basename(getwd())
        makeActiveBinding('status', function() announce(), environment(anchor))
        "#,
    );
    assert_success(&fixture.build(), "build");
    fixture.assert_behavior(
        "directory <- file.path(tempdir(), 'chosen-directory'); dir.create(directory); setwd(directory); options(slinker.hook='chosen'); Sys.setenv(SLINKER_HOOK='set'); stopifnot(identical(linkroot::use(), c('chosen', 'set', 'chosen-directory', 'announced')))",
    );
}

#[test]
fn a_load_hook_may_read_the_session() {
    for read in [
        "date()",
        "proc.time()",
        "l10n_info()",
        "Sys.localeconv()",
        "file.mtime('hook')",
    ] {
        let fixture = fixture(&format!(
            "state$read <- {read}; makeActiveBinding('status', function() 'ready', environment(anchor))"
        ));
        assert_success(&fixture.build(), read);
    }
}

#[test]
fn a_load_hook_may_not_change_the_session() {
    assert_each_blocks(&[
        ("announce()", "cat"),
        ("writeLines('hook output')", "writeLines"),
        ("write('hook output', '')", "write"),
        ("print.default('hook output')", "print.default"),
        ("dput('hook output')", "dput"),
        ("utils::str('hook output')", "str"),
        (
            "packageStartupMessage('hook output')",
            "packageStartupMessage",
        ),
        (".Deprecated('other')", ".Deprecated"),
        ("Sys.setLanguage('de')", "Sys.setLanguage"),
        ("close(pipe('echo hook'))", "pipe"),
        ("print.function(anchor)", "print.function"),
        ("traceback(1)", "traceback"),
        ("dump('anchor', '')", "dump"),
        (".NotYetUsed('a', error = FALSE)", ".NotYetUsed"),
        ("utils::write.table(1)", "write.table"),
        ("utils::write.csv(1)", "write.csv"),
        ("utils::timestamp()", "timestamp"),
        ("utils::txtProgressBar()", "txtProgressBar"),
        ("set.seed(1)", "set.seed"),
        ("RNGkind('Wichmann-Hill')", "RNGkind"),
        ("state$option <- sample(2)", "sample"),
        ("state$option <- stats::runif(1)", "runif"),
        ("attach(list(hook = 1))", "attach"),
        ("Sys.umask('077')", "Sys.umask"),
        ("file.create(tempfile())", "file.create"),
        ("Sys.setFileTime('hook', 0)", "Sys.setFileTime"),
        ("addTaskCallback(function(...) TRUE)", "addTaskCallback"),
        ("assign('hook', 1, envir = globalenv())", "assign"),
        ("assign('hook', 1, envir = .GlobalEnv)", "assign"),
    ]);
}

#[test]
fn a_load_hook_may_not_call_what_only_the_search_path_provides() {
    for call in ["runif(1)", "str(1)"] {
        let result = fixture(call).build();
        let stderr = String::from_utf8_lossy(&result.stderr);
        let called = call.trim_end_matches("(1)");
        assert!(!result.status.success(), "{call} was accepted");
        assert!(
            stderr.contains(&format!("slinker cannot follow: `{called}`")),
            "{call}: {stderr}"
        );
    }
}

#[test]
fn a_load_hook_may_not_show_an_object() {
    let result = fixture("methods::show(1)").build();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success());
    assert!(
        stderr.contains("slinker cannot follow: `methods::show(1)`"),
        "{stderr}"
    );
}

#[test]
fn a_load_hook_may_not_change_the_global_environment_it_holds() {
    for (effect, operation) in [
        (
            "global <- globalenv(); assign('hook', 1, envir = global)",
            "assign",
        ),
        ("global <- globalenv(); global$hook <- 1", "<-"),
        ("global <- .GlobalEnv; global[['hook']] <- 1", "<-"),
        ("global <- as.environment(1); global$hook <- 1", "<-"),
        ("held <- list(e = globalenv()); held$e$hook <- 1", "<-"),
        ("rm(list = 'hook', envir = globalenv())", "rm"),
        ("local(hook <- 1, envir = globalenv())", "<-"),
        ("(function(e) e$hook <- 1)(globalenv())", "<-"),
        (
            "name <- tolower('HOOK'); global <- globalenv(); assign(name, 1, envir = global)",
            "assign",
        ),
        (
            "name <- tolower('HOOK'); global <- globalenv(); global[[name]] <- 1",
            "<-",
        ),
        ("put <- function(e) e$hook <- 1; put(globalenv())", "<-"),
    ] {
        assert_blocks(effect, operation);
    }
}

#[test]
fn a_load_hook_may_not_change_the_global_environment_through_a_helper() {
    for helper in [
        "put <- function(e) e$hook <- 1\n.onLoad <- function(libname, pkgname) put(globalenv())\n",
        "put <- function(e = globalenv()) e$hook <- 1\n.onLoad <- function(libname, pkgname) put()\n",
        "global <- function() globalenv()\n.onLoad <- function(libname, pkgname) { e <- global(); e$hook <- 1 }\n",
    ] {
        let fixture = LinkedFixture::new(
            (
                "export(run)\n",
                &format!("{helper}run <- function() NULL\n"),
            ),
            (
                "importFrom(linkdep, run)\nexport(use)\n",
                "use <- function() run()\n",
            ),
        );
        let result = fixture.build();
        assert!(!result.status.success(), "{helper} was accepted");
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(stderr.contains("Linked load hook runs `<-`"), "{stderr}");
    }
}

#[test]
fn a_load_hook_runs_the_local_function_that_other_code_puts_in_place() {
    let fixture = LinkedFixture::new(
        (
            "export(run)\n",
            r#"
seen <- new.env()
note <- function() seen$x <- "package"
.onLoad <- function(libname, pkgname) {
  note <- function() seen$x <- "local"
  change <- getOption("linkdep.change", function(frame) NULL)
  change(environment())
  note()
}
run <- function() seen$x
"#,
        ),
        (
            "importFrom(linkdep, run)\nexport(use)\n",
            "use <- function() run()\n",
        ),
    );
    assert_success(&fixture.build(), "build a load hook that calls a local");
    fixture.assert_behavior("stopifnot(identical(linkroot::use(), 'local'))");
    fixture.assert_generated_behavior(
        "options(linkdep.change = function(frame) rm('note', envir = frame)); stopifnot(identical(linkroot::use(), 'package'))",
    );
    fixture.assert_original_behavior(
        "options(linkdep.change = function(frame) rm('note', envir = frame)); stopifnot(identical(linkroot::use(), 'package'))",
    );
}

#[test]
fn a_function_that_only_runs_later_may_change_the_global_environment() {
    let fixture = LinkedFixture::new(
        (
            "export(run)\n",
            "state <- new.env()\n.onLoad <- function(libname, pkgname) state$loaded <- TRUE\nrun <- function() { global <- globalenv(); global$later <- state$loaded; global$later }\n",
        ),
        (
            "importFrom(linkdep, run)\nexport(use)\n",
            "use <- function() run()\n",
        ),
    );
    assert_success(&fixture.build(), "build a run-time global assignment");
    fixture.assert_behavior("stopifnot(linkroot::use())");
}

#[test]
fn a_load_hook_may_not_change_the_session_through_a_function_value() {
    assert_each_blocks(&[
        ("lapply('hook output', cat)", "cat"),
        ("lapply('hook output', utils::str)", "str"),
        ("lapply(1, stats::runif)", "runif"),
        ("do.call('cat', list('hook output'))", "cat"),
        ("do.call(writeLines, list('hook output'))", "writeLines"),
    ]);
}

#[test]
fn a_load_hook_that_reads_its_active_binding_runs_it() {
    assert_blocks(
        r#"
        makeActiveBinding('status', function() announce(), environment(anchor))
        state$option <- status
        "#,
        "cat",
    );
}

#[test]
fn a_function_run_both_now_and_later_still_blocks() {
    assert_blocks(
        r#"
        makeActiveBinding('status', function() announce(), environment(anchor))
        announce()
        "#,
        "cat",
    );
}

#[test]
fn reading_one_active_binding_runs_only_its_function() {
    let fixture = fixture(
        r#"
        makeActiveBinding('status', function() announce(), environment(anchor))
        makeActiveBinding('mode', function() 'quiet', environment(anchor))
        state$option <- mode
        "#,
    );
    assert_success(&fixture.build(), "build");
    fixture.assert_behavior("stopifnot(identical(linkroot::use(), c('quiet', 'announced')))");
}

#[test]
fn an_active_binding_used_through_its_namespace_runs() {
    for usage in [
        "asNamespace('linkdep')$status",
        "ns <- asNamespace('linkdep'); state$option <- ns[['status']]",
        "get('status', envir = asNamespace('linkdep'))",
        "get0('status', asNamespace('linkdep'))",
        "environment(anchor)$status",
        "topenv()$status",
        "parent.env(environment())$status",
        "assign('status', 1, envir = asNamespace('linkdep'))",
        "ns <- asNamespace('linkdep'); ns$status <- 1",
        "e <- environment(anchor); e[['status']] <- 1",
    ] {
        assert_blocks(
            &format!(
                "makeActiveBinding('status', function(value) announce(), environment(anchor)); {usage}"
            ),
            "cat",
        );
    }
}

#[test]
fn an_assignment_that_reaches_the_namespace_runs_the_active_binding() {
    for assignment in [
        "assign('status', 1, inherits = TRUE)",
        "base::assign('status', 1, inherits = TRUE)",
        "assign('status', 1, inh = TRUE)",
        "(function() assign('status', 1, envir = parent.frame(), inherits = TRUE))()",
        "store <- assign; store('status', 1, inherits = TRUE)",
    ] {
        assert_blocks(
            &format!(
                "makeActiveBinding('status', function(value) announce(), environment(anchor)); {assignment}"
            ),
            "cat",
        );
    }
    let fixture = fixture(
        "makeActiveBinding('status', function(value) announce(), environment(anchor)); assign('status', 1); assign('status', 1, inherits = FALSE)",
    );
    assert_success(&fixture.build(), "a local assignment");
}

#[test]
fn an_active_binding_read_by_another_one_runs() {
    assert_blocks(
        r#"
        makeActiveBinding('status', function() announce(), environment(anchor))
        makeActiveBinding('mode', function() status, environment(anchor))
        state$option <- mode
        "#,
        "cat",
    );
}

#[test]
fn storing_a_binding_from_inside_a_read_one_does_not_run_it() {
    let fixture = fixture(
        r#"
        makeActiveBinding('mode', function() {
          makeActiveBinding('status', function() announce(), environment(anchor))
          'quiet'
        }, environment(anchor))
        state$option <- mode
        "#,
    );
    assert_success(&fixture.build(), "build");
    fixture.assert_behavior("stopifnot(identical(linkroot::use(), c('quiet', 'announced')))");
}

#[test]
fn a_load_hook_may_not_change_the_working_directory() {
    assert_blocks("setwd(tempdir())", "setwd");
}
