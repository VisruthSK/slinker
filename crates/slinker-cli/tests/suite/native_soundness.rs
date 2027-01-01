use crate::common::{
    UNAUDITED_R, assert_success, build_native, discover_r_home, install_package, run_r,
    run_r_output,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const NATIVE_SOURCE: &str = r#"
#ifndef _WIN32
#define _GNU_SOURCE
#include <dlfcn.h>
#else
#include <windows.h>
#endif
#include <stdio.h>
#include <string.h>
#include <R.h>
#include <Rinternals.h>
#include <R_ext/Rdynload.h>
static int count = 0;
SEXP zero(void) { return Rf_ScalarInteger(42); }
SEXP same_c(void) { return Rf_ScalarInteger(7); }
SEXP same_call(void) { return Rf_ScalarInteger(42); }
SEXP external_tick(SEXP call, SEXP op, SEXP args, SEXP env) {
    return Rf_ScalarInteger(++count);
}
SEXP asset(void) {
    char path[4096];
#ifdef _WIN32
    HMODULE module;
    if (!GetModuleHandleExA(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS |
        GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, (LPCSTR)&asset, &module) ||
        !GetModuleFileNameA(module, path, sizeof(path))) return Rf_ScalarInteger(-2);
    char *separator = strrchr(path, '\\');
#else
    Dl_info info;
    if (!dladdr((void *)&asset, &info) || strlen(info.dli_fname) >= sizeof(path))
        return Rf_ScalarInteger(-2);
    strcpy(path, info.dli_fname);
    char *separator = strrchr(path, '/');
#endif
    if (!separator) return Rf_ScalarInteger(-2);
    strcpy(separator + 1, "value.txt");
    FILE *file = fopen(path, "r");
    int value = -1;
    if (file) { if (fscanf(file, "%d", &value) != 1) value = -3; fclose(file); }
    return Rf_ScalarInteger(value);
}
static const R_CMethodDef c_methods[] = {
    {"same", (DL_FUNC)&same_c, 0, NULL}, {NULL, NULL, 0, NULL}
};
static const R_CallMethodDef call_methods[] = {
    {"same", (DL_FUNC)&same_call, 0}, {"zero", (DL_FUNC)&zero, 0},
    {"asset", (DL_FUNC)&asset, 0}, {NULL, NULL, 0}
};
static const R_ExternalMethodDef external_methods[] = {
    {"external_tick", (DL_FUNC)&external_tick, -1}, {NULL, NULL, 0}
};
void R_init_nativedep(DllInfo *dll) {
    R_registerRoutines(dll, c_methods, call_methods, NULL, external_methods);
    R_useDynamicSymbols(dll, FALSE);
}
"#;

struct Fixture {
    directory: tempfile::TempDir,
    r: PathBuf,
    library: PathBuf,
    root: PathBuf,
    output: PathBuf,
    summaries: PathBuf,
}

impl Fixture {
    fn new(code: &str) -> Self {
        Self::with_source(code, NATIVE_SOURCE)
    }

    fn with_source(code: &str, source: &str) -> Self {
        Self::with_files(code, source, "", &[])
    }

    fn with_files(code: &str, source: &str, directives: &str, files: &[(&str, &str)]) -> Self {
        Self::assemble(code, source, directives, files, None)
    }

    fn with_helper(code: &str, source: &str, import: &str, helper: &str) -> Self {
        Self::assemble(code, source, &format!("{import}\n"), &[], Some(helper))
    }

    fn assemble(
        code: &str,
        source: &str,
        directives: &str,
        files: &[(&str, &str)],
        helper: Option<&str>,
    ) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let r = discover_r_home();
        let library = directory.path().join("original");
        fs::create_dir(&library).unwrap();
        if let Some(code) = helper {
            let path = directory.path().join("nativehelper");
            package(&path, "nativehelper", "", code);
            fs::write(path.join("NAMESPACE"), "export(imported)\n").unwrap();
            install_package(&r, &path, &library);
        }
        let dep = directory.path().join("nativedep");
        let imports = helper.map_or("", |_| "Imports: nativehelper\n");
        package(&dep, "nativedep", imports, code);
        fs::write(
            dep.join("NAMESPACE"),
            format!(
                "{directives}useDynLib(nativedep, .registration=TRUE, .fixes='C_')\nexport(run)\n"
            ),
        )
        .unwrap();
        fs::create_dir(dep.join("src")).unwrap();
        fs::write(dep.join("src/native.c"), source).unwrap();
        for (name, contents) in files {
            fs::write(dep.join("src").join(name), contents).unwrap();
        }
        install_package(&r, &dep, &library);
        // Install a companion file next to the actual DLL on every target architecture.
        run_r(
            &r,
            &library,
            "paths <- list.files(system.file('libs', package='nativedep'), recursive=TRUE, full.names=TRUE); paths <- paths[endsWith(paths, .Platform$dynlib.ext)]; writeLines('42', file.path(dirname(paths[[1L]]), 'value.txt'))",
        );
        let root = directory.path().join("nativeroot");
        package(
            &root,
            "nativeroot",
            "Imports: nativedep\n",
            "run <- function() nativedep::run()\n",
        );
        install_package(&r, &root, &library);
        let output = directory.path().join("generated");
        let summaries = directory.path().join("summaries.json");
        Self {
            directory,
            r,
            library,
            root,
            output,
            summaries,
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_slinker"));
        command
            .arg("build")
            .arg(&self.root)
            .arg("--lib")
            .arg(&self.library)
            .arg("--output")
            .arg(&self.output);
        command
    }

    fn build(&self) -> Output {
        build_native(|| self.command(), "nativedep", &self.summaries)
    }

    fn build_declaring(&self, facts: &str) -> Output {
        let analysis = Command::new(env!("CARGO_BIN_EXE_slinker"))
            .args(["analyze", "--json", "--lib"])
            .arg(&self.library)
            .arg(&self.root)
            .env_remove("SLINKER_NATIVE_SUMMARIES")
            .output()
            .unwrap();
        let report: serde_json::Value = serde_json::from_slice(&analysis.stdout).unwrap();
        let fingerprint = report["packages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|package| package["name"] == "nativedep")
            .and_then(|package| package["image_fingerprint"].as_str())
            .unwrap();
        fs::write(&self.summaries, format!(r#"{{"schema":1,"packages":[{{"package":"nativedep","version":"1.0.0","origin":"installed","image_fingerprint":"{fingerprint}","components":[{{"component":"nativedep","safety":"safe"{facts}}}]}}]}}"#)).unwrap();
        self.command()
            .env("SLINKER_NATIVE_SUMMARIES", &self.summaries)
            .output()
            .unwrap()
    }

    fn compare(&self, oracle: &str, after_load: &str) {
        assert_success(
            &run_r_output(&self.r, &self.library, oracle),
            "original native oracle",
        );
        assert_success(&self.build(), "build native regression");
        self.compare_generated(oracle, after_load);
    }

    fn compare_calling_r(&self, oracle: &str) {
        assert_success(
            &run_r_output(&self.r, &self.library, oracle),
            "original native oracle",
        );
        if self.builds_without_audit() {
            self.compare_generated(oracle, "");
        }
    }

    fn builds_without_audit(&self) -> bool {
        let result = self
            .command()
            .env_remove("SLINKER_NATIVE_SUMMARIES")
            .output()
            .unwrap();
        let audited = !String::from_utf8_lossy(&result.stderr).contains(UNAUDITED_R);
        if audited {
            assert_success(&result, "build library that calls R");
        } else {
            assert!(!result.status.success(), "unlisted R was accepted");
            assert!(!self.output.exists());
        }
        audited
    }

    fn compare_generated(&self, oracle: &str, after_load: &str) {
        let generated = self.directory.path().join("generated-library");
        fs::create_dir(&generated).unwrap();
        install_package(&self.r, &self.output, &generated);
        assert_success(
            &run_r_output(&self.r, &generated, oracle),
            "generated native oracle, dependency absent",
        );
        let libraries = std::env::join_paths([&generated, &self.library]).unwrap();
        run_r(&self.r, &libraries, oracle);
        run_r(
            &self.r,
            &libraries,
            &format!("loadNamespace('nativedep'); {oracle}"),
        );
        if !after_load.is_empty() {
            run_r(&self.r, &libraries, after_load);
        }
    }
}

fn package(path: &Path, name: &str, imports: &str, code: &str) {
    fs::create_dir_all(path.join("R")).unwrap();
    fs::write(path.join("DESCRIPTION"), format!("Package: {name}\nVersion: 1.0.0\nTitle: Native regression\nDescription: Original R is the oracle.\nLicense: MIT\nAuthor: Test\nMaintainer: Test <test@example.com>\n{imports}")).unwrap();
    fs::write(path.join("NAMESPACE"), "export(run)\n").unwrap();
    fs::write(path.join("R/code.R"), code).unwrap();
}

#[test]
fn native_string_argument_validation_is_not_lost_by_pointer_lowering() {
    let fixture = Fixture::new(
        "run <- function() tryCatch(.Call('zero', 1L, PACKAGE='nativedep'), error=function(e) 'arity')\n",
    );
    fixture.compare("stopifnot(identical(nativeroot::run(), 'arity'))", "");
}

#[test]
fn native_relocations_preserve_the_registered_interface_and_symbol_class() {
    let fixture = Fixture::new(
        "run <- function() list(.Call('same', PACKAGE='nativedep'), class(C_zero$address), .Call(C_zero), tryCatch(.Call(C_same), error=function(e) 'wrong-interface'))\n",
    );
    fixture.compare(
        "stopifnot(identical(nativeroot::run(), list(42L, 'RegisteredNativeSymbol', 42L, 'wrong-interface')))",
        "",
    );
}

#[test]
fn external2_uses_the_private_dll_after_the_real_dependency_loads() {
    let fixture = Fixture::new(
        "run <- function() c(.External2('external_tick', PACKAGE='nativedep'), .External2(C_external_tick))\n",
    );
    fixture.compare("stopifnot(identical(nativeroot::run(), 1:2))", "stopifnot(identical(nativeroot::run(), 1:2)); loadNamespace('nativedep'); for (i in 1:5) nativedep::run(); stopifnot(identical(nativeroot::run(), 3:4))");
}

#[test]
fn private_native_library_keeps_its_companion_files() {
    let fixture = Fixture::new("run <- function() .Call('asset', PACKAGE='nativedep')\n");
    fixture.compare("stopifnot(identical(nativeroot::run(), 42L))", "");
}

#[test]
fn compiled_native_pointer_arity_that_source_restoration_cannot_preserve_blocks() {
    let fixture = Fixture::new("run <- function() .Call(C_zero, 1L)\n");
    run_r(
        &fixture.r,
        &fixture.library,
        "stopifnot(identical(nativeroot::run(), 42L))",
    );
    let result = fixture.build();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        !result.status.success(),
        "unpreserved compiled pointer call was accepted"
    );
    assert!(stderr.contains("UnknownNativeLookup"), "{stderr}");
    assert!(!stderr.contains("UnknownNativeEffects"), "{stderr}");
    assert!(!fixture.output.exists());
}

const PASSIVE_SOURCE: &str = r#"
#include <R.h>
#include <Rinternals.h>
#include <R_ext/Rdynload.h>
SEXP run(SEXP x) {
    SEXP result = PROTECT(Rf_allocVector(INTSXP, 1));
    INTEGER(result)[0] = Rf_asInteger(x) + 1;
    UNPROTECT(1);
    return result;
}
static const R_CallMethodDef methods[] = {{"run", (DL_FUNC)&run, 1}, {NULL, NULL, 0}};
void R_init_nativedep(DllInfo *dll) {
    R_registerRoutines(dll, NULL, methods, NULL, NULL);
    R_useDynamicSymbols(dll, FALSE);
}
"#;

fn routine(headers: &str, body: &str) -> String {
    format!(
        "{headers}\n#include <R.h>\n#include <Rinternals.h>\n#include <R_ext/Rdynload.h>\nSEXP run(SEXP x) {{\n{body}\n}}\nstatic const R_CallMethodDef methods[] = {{{{\"run\", (DL_FUNC)&run, 1}}, {{NULL, NULL, 0}}}};\nvoid R_init_nativedep(DllInfo *dll) {{\n    R_registerRoutines(dll, NULL, methods, NULL, NULL);\n    R_useDynamicSymbols(dll, FALSE);\n}}\n"
    )
}

fn rejection(fixture: &Fixture, reason: &str) {
    let result = fixture
        .command()
        .env_remove("SLINKER_NATIVE_SUMMARIES")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success(), "unproven library was accepted");
    assert!(stderr.contains("UnknownNativeEffects"), "{stderr}");
    if !stderr.contains(UNAUDITED_R) {
        assert!(stderr.contains(reason), "{stderr}");
    }
    assert!(!fixture.output.exists());
}

#[test]
fn library_that_cannot_call_r_needs_no_audit() {
    let fixture = Fixture::with_source("run <- function() .Call(C_run, 41L)\n", PASSIVE_SOURCE);
    fixture.compare("stopifnot(identical(nativeroot::run(), 42L))", "");
}

#[test]
fn library_that_looks_up_functions_while_running_blocks() {
    let source = routine(
        "#ifdef _WIN32\n#include <windows.h>\n#else\n#include <dlfcn.h>\n#endif",
        "#ifdef _WIN32\n    void *found = (void *)GetProcAddress(GetModuleHandleA(\"R.dll\"), \"Rf_eval\");\n#else\n    void *found = dlsym(RTLD_DEFAULT, \"Rf_eval\");\n#endif\n    return Rf_ScalarLogical(found != NULL);",
    );
    rejection(
        &Fixture::with_source("run <- function() .Call(C_run, 41L)\n", &source),
        "can look up functions while running",
    );
}

#[test]
fn second_library_calls_the_function_it_names() {
    let helpers = tempfile::tempdir().unwrap();
    fs::write(
        helpers.path().join("helper.c"),
        "#include <R.h>\n#include <Rinternals.h>\nSEXP helper_call(SEXP x) { SEXP result = PROTECT(Rf_eval(PROTECT(Rf_lang2(Rf_install(\"addone\"), PROTECT(Rf_ScalarInteger(41)))), x)); UNPROTECT(3); return result; }\n",
    )
    .unwrap();
    let name = if cfg!(windows) {
        "helper.dll"
    } else {
        "helper.so"
    };
    let r = slinker_core::r_executable(&discover_r_home()).unwrap();
    let compiled = Command::new(r)
        .args(["CMD", "SHLIB", "-o", name, "helper.c"])
        .current_dir(helpers.path())
        .output()
        .unwrap();
    assert_success(&compiled, "compile the second library");
    let helper = helpers.path().join(name);
    if cfg!(target_os = "macos") {
        let renamed = Command::new("install_name_tool")
            .args(["-id", "@loader_path/helper.so"])
            .arg(&helper)
            .output()
            .unwrap();
        assert_success(&renamed, "name the second library");
    }
    let helper = helper.to_string_lossy().replace('\\', "/");
    let rpath = if cfg!(target_os = "linux") {
        " -Wl,-rpath,'$$ORIGIN'"
    } else {
        ""
    };
    let link = if cfg!(target_os = "linux") {
        format!("-L{} -l:{name}", helpers.path().display())
    } else {
        helper.clone()
    };
    let source = routine(
        "#include <Rinternals.h>\nextern SEXP helper_call(SEXP x);",
        "return helper_call(x);",
    );
    let fixture = Fixture::with_files(
        "addone <- function(x) x + 1L\nrun <- function() .Call(C_run, environment())\n",
        &source,
        "useDynLib(helper)\n",
        &[
            ("Makevars", &format!("PKG_LIBS = {link}{rpath}\n")),
            (
                "install.libs.R",
                &format!(
                    "target <- file.path(R_PACKAGE_DIR, paste0('libs', R_ARCH))\ndir.create(target, recursive = TRUE, showWarnings = FALSE)\nstopifnot(file.copy(c(Sys.glob(paste0('*', SHLIB_EXT)), '{helper}'), target, overwrite = TRUE))\n"
                ),
            ),
        ],
    );
    fixture.compare_calling_r("stopifnot(identical(nativeroot::run(), 42L))");
}

#[test]
fn library_that_prints_blocks_only_when_a_load_hook_calls_it() {
    let source = routine("", "Rprintf(\"called\\n\");\n    return x;");
    let fixture = Fixture::with_source("run <- function() .Call(C_run, 41L)\n", &source);
    fixture.compare("stopifnot(identical(nativeroot::run(), 41L))", "");

    let hooked = Fixture::with_source(
        "run <- function() 1L\n.onLoad <- function(libname, pkgname) .Call(C_run, 41L)\n",
        &source,
    );
    let result = hooked.build();
    let stderr = String::from_utf8_lossy(&result.stderr);
    if !hooked.summaries.exists() {
        assert!(!result.status.success(), "printing load hook was accepted");
        assert!(stderr.contains("Linked load hook runs"), "{stderr}");
        assert!(stderr.contains("Rprintf"), "{stderr}");
    }
}

#[test]
fn library_that_returns_a_classed_object_dispatches_as_the_original() {
    let source = routine(
        "",
        "SEXP result = PROTECT(Rf_ScalarInteger(Rf_asInteger(x)));\n    Rf_setAttrib(result, R_ClassSymbol, Rf_mkString(\"nativething\"));\n    UNPROTECT(1);\n    return result;",
    );
    let fixture = Fixture::with_source(
        "format.nativething <- function(x, ...) paste('thing', unclass(x))\nrun <- function() { result <- .Call(C_run, 41L); c(class(result), format(result)) }\n",
        &source,
    );
    fixture.compare(
        "stopifnot(identical(nativeroot::run(), c('nativething', 'thing 41')))",
        "",
    );
}

#[test]
fn library_that_converts_vectors_needs_no_audit() {
    let source = routine("", "return Rf_coerceVector(x, STRSXP);");
    let fixture = Fixture::with_source("run <- function() .Call(C_run, c(a = 41L))\n", &source);
    fixture.compare("stopifnot(identical(nativeroot::run(), c(a = '41')))", "");
}

#[test]
fn a_summary_can_declare_session_effects() {
    let source = routine("", "return x;");
    for (hook, blocks) in [
        ("", false),
        (
            ".onLoad <- function(libname, pkgname) .Call(C_run, 41L)\n",
            true,
        ),
    ] {
        let fixture = Fixture::with_source(
            &format!("run <- function() .Call(C_run, 41L)\n{hook}"),
            &source,
        );
        let result = fixture.build_declaring(r#","session_effects":["printing"]"#);
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert_eq!(result.status.success(), !blocks, "{stderr}");
        assert_eq!(
            stderr.contains("into compiled code that can use printing"),
            blocks,
            "{stderr}"
        );
    }
}

#[test]
fn library_that_draws_random_numbers_follows_the_seed() {
    let source = routine(
        "",
        "GetRNGstate();\n    double drawn = unif_rand();\n    PutRNGstate();\n    return Rf_ScalarReal(drawn);",
    );
    let fixture = Fixture::with_source("run <- function() .Call(C_run, 41L)\n", &source);
    fixture.compare(
        "set.seed(1); drawn <- c(nativeroot::run(), runif(1)); set.seed(1); stopifnot(identical(drawn, runif(2)))",
        "",
    );
}

const CALL_NAMED: &str = "SEXP call = PROTECT(Rf_lang2(Rf_install(NAME), PROTECT(Rf_ScalarInteger(41))));\n    SEXP result = PROTECT(Rf_eval(call, x));\n    UNPROTECT(3);\n    return result;";

fn call_named(name: &str) -> String {
    routine("", &CALL_NAMED.replace("NAME", name))
}

#[test]
fn compiled_code_calls_the_function_it_names() {
    let fixture = Fixture::with_source(
        "nested <- function(x) x + 1L\naddone <- function(x) nested(x)\nrun <- function() .Call(C_run, environment())\n",
        &call_named("\"addone\""),
    );
    fixture.compare_calling_r("stopifnot(identical(nativeroot::run(), 42L))");
}

#[test]
fn compiled_code_that_replaces_a_local_helper_still_finds_every_method() {
    let fixture = Fixture::with_source(
        "format.thing <- function(x, ...) 'thing'\nrun <- function() { helper <- function(y) 'closure'; .Call(C_run, function() 1); y <- 1; class(y) <- 'thing'; helper(y) }\n",
        &routine(
            "",
            "Rf_defineVar(Rf_install(\"helper\"), Rf_findFun(Rf_install(\"format\"), R_BaseEnv), R_ClosureEnv(x));\n    return R_NilValue;",
        ),
    );
    fixture.compare_calling_r("stopifnot(identical(nativeroot::run(), 'thing'))");
}

#[test]
fn compiled_code_that_calls_a_base_generic_finds_every_method() {
    let fixture = Fixture::with_source(
        "format.thing <- function(x, ...) 'thing'\nrun <- function() { y <- 1; class(y) <- 'thing'; .Call(C_run, function() y) }\n",
        &routine(
            "",
            "SEXP call = PROTECT(Rf_lang2(Rf_install(\"format\"), Rf_install(\"y\")));\n    SEXP result = PROTECT(Rf_eval(call, R_ClosureEnv(x)));\n    UNPROTECT(2);\n    return result;",
        ),
    );
    fixture.compare_calling_r("stopifnot(identical(nativeroot::run(), 'thing'))");
}

#[test]
fn compiled_code_calls_the_function_named_by_the_end_of_a_longer_string() {
    let fixture = Fixture::with_source(
        "addone <- function(x) x + 1L\nrun <- function() .Call(C_run, environment())\n",
        &call_named("\"never_addone\" + 6"),
    );
    fixture.compare_calling_r("stopifnot(identical(nativeroot::run(), 42L))");
}

#[test]
fn compiled_code_calls_a_function_it_names_in_a_private_environment() {
    let source = routine(
        "",
        &CALL_NAMED
            .replace("NAME", "\"addone\"")
            .replace("Rf_eval(call, x)", "Rf_eval(call, R_ClosureEnv(x))"),
    );
    let fixture = Fixture::with_source(
        "run <- local({\n  addone <- function(x) x + 1L\n  probe <- function() NULL\n  function() .Call(C_run, probe)\n})\n",
        &source,
    );
    fixture.compare_calling_r(
        "assign('addone', function(x) 'wrong', envir = globalenv()); stopifnot(identical(nativeroot::run(), 42L))",
    );
}

#[test]
fn compiled_code_calls_an_imported_function_it_names() {
    let source = call_named("\"imported\"");
    for import in ["importFrom(nativehelper, imported)", "import(nativehelper)"] {
        let fixture = Fixture::with_helper(
            "run <- function() .Call(C_run, environment())\n",
            &source,
            import,
            "imported <- function(x) x + 1L\n",
        );
        fixture.compare_calling_r("stopifnot(identical(nativeroot::run(), 42L))");
    }
}

#[test]
fn compiled_code_that_gets_a_classed_result_from_r_dispatches_as_the_original() {
    let fixture = Fixture::with_source(
        "make_thing <- function(x) structure(x, class = 'nativething')\nformat.nativething <- function(x, ...) paste('thing', unclass(x))\nrun <- function() { result <- .Call(C_run, environment()); c(class(result), format(result)) }\n",
        &call_named("\"make_thing\""),
    );
    fixture
        .compare_calling_r("stopifnot(identical(nativeroot::run(), c('nativething', 'thing 41')))");
}

#[test]
fn function_name_built_while_running_reports_what_slinker_removed() {
    let source = routine(
        "#include <stdio.h>",
        &format!(
            "char name[16];\n    snprintf(name, sizeof(name), \"add%s\", \"one\");\n    {}",
            CALL_NAMED.replace("NAME", "name")
        ),
    );
    let fixture = Fixture::with_source(
        "addone <- function(x) x + 1L\nrun <- function() .Call(C_run, environment())\n",
        &source,
    );
    run_r(
        &fixture.r,
        &fixture.library,
        "stopifnot(identical(nativeroot::run(), 42L))",
    );
    if fixture.builds_without_audit() {
        fixture.compare_generated(
            "message <- tryCatch(nativeroot::run(), error = conditionMessage); stopifnot(grepl('`nativedep::addone` was removed by slinker', message, fixed = TRUE))",
            "",
        );
    }
}

#[test]
fn compiled_code_that_can_find_a_package_by_name_blocks() {
    for (body, lookup) in [
        (
            "return R_FindNamespace(Rf_mkString(\"nativedep\"));",
            "`R_FindNamespace`",
        ),
        (
            "return Rf_eval(PROTECT(Rf_lang2(Rf_install(\"asNamespace\"), PROTECT(Rf_mkString(\"nativedep\")))), R_BaseEnv);",
            "`asNamespace`",
        ),
        (
            "return R_ParseEvalString(\"nativedep::run\", R_BaseEnv);",
            "`nativedep::`",
        ),
    ] {
        rejection(
            &Fixture::with_source("run <- function() .Call(C_run, 41L)\n", &routine("", body)),
            lookup,
        );
    }
}

#[test]
fn load_hook_that_enters_compiled_code_able_to_run_r_blocks() {
    let fixture = Fixture::with_source(
        "addone <- function(x) x + 1L\nrun <- function() 1L\n.onLoad <- function(libname, pkgname) .Call(C_run, environment())\n",
        &call_named("\"addone\""),
    );
    let result = fixture.command().output().unwrap();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        !result.status.success(),
        "load hook that runs R was accepted"
    );
    if !stderr.contains(UNAUDITED_R) {
        assert!(stderr.contains("Linked load hook runs"), "{stderr}");
        assert!(stderr.contains("`.Call(C_run, environment())`"), "{stderr}");
    }
}

#[test]
fn a_load_hook_runs_methods_for_the_classes_its_c_code_declares() {
    let fixture = Fixture::with_files(
        r"
        as.list.noisy <- function(x, ...) { cat('ran\n'); unclass(x) }
        .onLoad <- function(libname, pkgname) { sapply(.Call(C_zero), identity); invisible() }
        run <- function() 1L
        ",
        NATIVE_SOURCE,
        "S3method(as.list, noisy)\n",
        &[],
    );
    fs::write(
        fixture.root.join("NAMESPACE"),
        "importFrom(nativedep, run)\nexport(use)\n",
    )
    .unwrap();
    fs::write(fixture.root.join("R/code.R"), "use <- function() run()\n").unwrap();
    for (facts, blocker) in [
        ("", Some("cannot follow: `sapply(.Call(C_zero), identity)`")),
        (
            r#","returned_classes":["noisy"]"#,
            Some("cannot follow: `sapply(.Call(C_zero), identity)`"),
        ),
        (r#","returned_classes":["quiet"]"#, None),
        (r#","returned_classes":[]"#, None),
    ] {
        let result = fixture.build_declaring(facts);
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(
            blocker.is_none_or(|blocker| stderr.contains(blocker)),
            "{facts}: {stderr}"
        );
        assert_eq!(
            result.status.success(),
            blocker.is_none(),
            "{facts}: {stderr}"
        );
        if fixture.output.exists() {
            fs::remove_dir_all(&fixture.output).unwrap();
        }
    }
}

const MAKES_A_PERSON: &str = r#"
    SEXP person = PROTECT(R_do_new_object(PROTECT(R_do_MAKE_CLASS("Person"))));
    SEXP name = PROTECT(Rf_mkString("a"));
    R_do_slot_assign(person, Rf_install("name"), name);
    UNPROTECT(3);
    return person;
"#;
const FINDS_A_PERSON: &str = r#"
    return Rf_ScalarLogical(R_getClassDef("Person") != R_NilValue);
"#;
const CHECKS_FOR_A_PERSON: &str = r#"
    static const char *valid[] = {"Person", ""};
    return Rf_ScalarInteger(R_check_class_etc(Rf_ScalarInteger(1), valid));
"#;
const MENTIONS_A_PERSON: &str = r#"
    SEXP call = PROTECT(Rf_lang2(Rf_install("nchar"), PROTECT(Rf_mkString("Person"))));
    SEXP length = Rf_eval(call, R_BaseEnv);
    UNPROTECT(2);
    return length;
"#;

fn using_a_class(body: &str, run: &str) -> Fixture {
    Fixture::with_files(
        &format!(
            "setClass('Person', representation(name = 'character'))\nuses_class <- function() .Call(C_uses_class)\nrun <- function() {run}\n"
        ),
        &format!(
            r#"
#include <R.h>
#include <Rinternals.h>
#include <R_ext/Rdynload.h>
SEXP uses_class(void) {{{body}}}
static const R_CallMethodDef methods[] = {{{{"uses_class", (DL_FUNC)&uses_class, 0}}, {{NULL, NULL, 0}}}};
void R_init_nativedep(DllInfo *dll) {{
    R_registerRoutines(dll, NULL, methods, NULL, NULL);
    R_useDynamicSymbols(dll, FALSE);
}}
"#
        ),
        "importFrom(methods, setClass, representation)\n",
        &[],
    )
}

#[test]
fn compiled_code_that_looks_up_a_linked_class_blocks() {
    for (body, run, value) in [
        (MAKES_A_PERSON, "uses_class()@name", "'a'"),
        (FINDS_A_PERSON, "uses_class()", "TRUE"),
        (CHECKS_FOR_A_PERSON, "uses_class()", "-1L"),
        (MAKES_A_PERSON, "42L", "42L"),
    ] {
        let fixture = using_a_class(body, run);
        assert_success(
            &run_r_output(
                &fixture.r,
                &fixture.library,
                &format!("stopifnot(identical(nativeroot::run(), {value}))"),
            ),
            "original native oracle",
        );
        let result = fixture
            .command()
            .env_remove("SLINKER_NATIVE_SUMMARIES")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(!result.status.success(), "accepted: {run} with {body}");
        assert!(!fixture.output.exists());
        assert!(
            stderr.contains(UNAUDITED_R)
                || stderr.contains("nativedep::.__C__Person: holds an S4 object"),
            "{run} with {body}: {stderr}"
        );
    }
}

#[test]
fn compiled_code_that_only_mentions_a_linked_class_still_builds() {
    using_a_class(MENTIONS_A_PERSON, "uses_class()")
        .compare_calling_r("stopifnot(identical(nativeroot::run(), 6L))");
}

fn object_rewritten_with_text_from_c(body: &str) -> Fixture {
    Fixture::with_source(
        &format!(
            "hidden <- function(...) 'ran'\ncaller <- function(name) do.call(name, list())\nmake <- function() {{ held <- .Call(C_run, 41L); list(get = function() {body}) }}\nrun <- function() {{ made <- make(); frame <- environment(made$get); frame$held <- .Call(C_run, 41L); made$get() }}\n"
        ),
        &routine("", "return Rf_mkString(\"hidden\");"),
    )
}

#[test]
fn text_from_c_written_into_an_object_stays_data() {
    object_rewritten_with_text_from_c("paste(held, nchar(held))")
        .compare("stopifnot(identical(nativeroot::run(), 'hidden 6'))", "");
}

#[test]
fn text_from_c_written_into_an_object_cannot_name_a_function() {
    let mut unexpected = Vec::new();
    for body in [
        "do.call(held, list())",
        "do.call(held[[1]], list())",
        "{ name <- held; do.call(name, list()) }",
        "caller(held)",
        "match.fun(held)()",
        "lapply(1, held)[[1]]",
        "Reduce(held, 1:2)",
        "get(held)()",
        "{ found <- get(held); found() }",
        "eval(call(held))",
        "eval(as.call(list(as.name(held))))",
        "eval(parse(text = paste0(held, '()')))",
    ] {
        let fixture = object_rewritten_with_text_from_c(body);
        let result = fixture.build();
        let stderr = String::from_utf8_lossy(&result.stderr);
        if result.status.success() || !stderr.contains("build preflight failed") {
            unexpected.push(format!("{body}: {stderr}"));
        }
        assert!(!fixture.output.exists() || result.status.success());
    }
    assert!(unexpected.is_empty(), "{}", unexpected.join("\n"));
}

#[test]
fn a_default_from_compiled_code_rules_out_a_branch_two_functions_down() {
    let code = |hook: &str| {
        format!(
            r"
            missing_value <- function() .Call(C_run)
            is_absent <- function(x) missing(x) || identical(x, quote(expr = ))
            tell <- function(subclass) cat(subclass)
            check <- function(subclass) if (!is_absent(subclass)) tell(subclass)
            signal <- function(subclass = missing_value()) check(subclass)
            .onLoad <- function(libname, pkgname) {{ {hook}; invisible() }}
            run <- function() {{ signal(); 1L }}
            "
        )
    };
    let source = |result: &str| {
        format!(
            "#include <R.h>\n#include <Rinternals.h>\n#include <R_ext/Rdynload.h>\nSEXP run(void) {{ return {result}; }}\nstatic const R_CallMethodDef methods[] = {{{{\"run\", (DL_FUNC)&run, 0}}, {{NULL, NULL, 0}}}};\nvoid R_init_nativedep(DllInfo *dll) {{\n    R_registerRoutines(dll, NULL, methods, NULL, NULL);\n    R_useDynamicSymbols(dll, FALSE);\n}}\n"
        )
    };
    Fixture::with_source(&code("signal()"), &source("R_MissingArg")).compare(
        "stopifnot(identical(capture.output(nativeroot::run()), '[1] 1'))",
        "",
    );
    for (hook, result) in [
        ("signal('loud')", "R_MissingArg"),
        ("signal()", "R_GlobalEnv"),
        ("signal()", "R_NilValue"),
    ] {
        let fixture = Fixture::with_source(&code(hook), &source(result));
        let output = fixture.build();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success(),
            "{hook} with {result} was accepted"
        );
        assert!(
            stderr.contains("Linked load hook runs"),
            "{hook} with {result}: {stderr}"
        );
        assert!(!fixture.output.exists());
    }
}
