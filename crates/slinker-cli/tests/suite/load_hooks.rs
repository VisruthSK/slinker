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

fn assert_blocks(hook: &str, operation: &str) {
    let fixture = fixture(hook);
    let result = fixture.build();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success(), "{hook} was accepted");
    assert!(!fixture.output().exists());
    assert!(
        stderr.contains(&format!("Linked load hook runs `{operation}`")),
        "{stderr}"
    );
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
fn a_load_hook_may_not_change_the_session() {
    for (effect, operation) in [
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
        ("state$option <- date()", "date"),
        ("state$option <- proc.time()", "proc.time"),
        ("state$option <- l10n_info()", "l10n_info"),
        ("state$option <- Sys.localeconv()", "Sys.localeconv"),
        ("close(pipe('echo hook'))", "pipe"),
        ("print.function(anchor)", "print.function"),
        ("traceback(1)", "traceback"),
        ("dump('anchor', '')", "dump"),
        (".NotYetUsed('a', error = FALSE)", ".NotYetUsed"),
        ("methods::show(1)", "show"),
        ("utils::write.table(1)", "write.table"),
        ("utils::write.csv(1)", "write.csv"),
        ("utils::timestamp()", "timestamp"),
        ("utils::txtProgressBar()", "txtProgressBar"),
    ] {
        assert_blocks(effect, operation);
    }
}

#[test]
fn a_load_hook_may_not_change_the_session_through_a_function_value() {
    for (effect, operation) in [
        ("lapply('hook output', cat)", "cat"),
        ("lapply('hook output', utils::str)", "str"),
        ("do.call('cat', list('hook output'))", "cat"),
        ("do.call(writeLines, list('hook output'))", "writeLines"),
    ] {
        assert_blocks(effect, operation);
    }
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
fn a_load_hook_may_not_change_the_working_directory() {
    assert_blocks("setwd(tempdir())", "setwd");
}
