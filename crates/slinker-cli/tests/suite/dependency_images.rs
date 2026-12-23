use crate::common::{discover_r_home, install_packages, slinker};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn package(directory: &Path, name: &str, imports: &str, namespace: &str, code: &str) -> PathBuf {
    let root = directory.join(name);
    fs::create_dir_all(root.join("R")).expect("package directory");
    fs::write(
        root.join("DESCRIPTION"),
        format!(
            "Package: {name}\nVersion: 1.0.0\nTitle: Fixture {name}\nDescription: Dependency image fixture.\nAuthors@R: person('A', 'B', email='a@example.com', role=c('aut','cre'))\nLicense: MIT\nEncoding: UTF-8\n{imports}"
        ),
    )
    .expect("DESCRIPTION");
    fs::write(root.join("NAMESPACE"), namespace).expect("NAMESPACE");
    fs::write(root.join("R/code.R"), code).expect("R code");
    root
}

struct Universe {
    directory: tempfile::TempDir,
    library: PathBuf,
}

impl Universe {
    fn new() -> Self {
        let directory = tempfile::tempdir().expect("fixture directory");
        let library = directory.path().join("library");
        fs::create_dir(&library).expect("library");
        let universe = Self { directory, library };
        universe.install_leaf("leaf <- function() 1L\n");
        let middle = package(
            universe.directory.path(),
            "middle",
            "Imports: leaf\n",
            "importFrom(leaf, leaf)\nexport(middle)\n",
            "middle <- function() leaf()\n",
        );
        install_packages(&discover_r_home(), &[&middle], &universe.library);
        universe
    }

    fn install_leaf(&self, code: &str) {
        let leaf = package(self.directory.path(), "leaf", "", "export(leaf)\n", code);
        install_packages(&discover_r_home(), &[&leaf], &self.library);
    }

    fn analyze_source(&self, cache: &Path) {
        let root = package(
            self.directory.path(),
            "sourceroot",
            "Imports: middle\n",
            "importFrom(middle, middle)\nexport(entry)\n",
            "entry <- function() middle()\n",
        );
        let output = Command::new(env!("CARGO_BIN_EXE_slinker"))
            .args(["analyze", "--json", "--lib"])
            .arg(&self.library)
            .arg("--output")
            .arg(self.directory.path().join("analysis.json"))
            .arg(root)
            .env("SLINKER_CACHE_DIR", cache)
            .output()
            .expect("slinker analyze");
        crate::common::assert_success(&output, "slinker analyze");
    }
}

fn cleaned(cache: &Path, package: &str) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_slinker"))
        .args(["cache", "clean", package])
        .env("SLINKER_CACHE_DIR", cache)
        .output()
        .expect("slinker cache clean");
    crate::common::assert_success(&output, "slinker cache clean");
    String::from_utf8(output.stdout).expect("cache report")
}

#[test]
fn source_analyses_reuse_inspections_until_a_dependency_changes() {
    let universe = Universe::new();
    let caches = tempfile::tempdir().expect("caches");
    let [once, twice, changed] = ["once", "twice", "changed"].map(|name| caches.path().join(name));
    universe.analyze_source(&once);
    universe.analyze_source(&twice);
    universe.analyze_source(&twice);
    universe.analyze_source(&changed);
    universe.install_leaf("leaf <- function() 2L\n");
    universe.analyze_source(&changed);

    let inspected_once = cleaned(&once, "middle");
    assert_eq!(cleaned(&twice, "middle"), inspected_once);
    assert_ne!(cleaned(&changed, "middle"), inspected_once);
}

#[test]
fn a_library_that_calls_its_dependency_while_loading_is_inspected_in_a_fresh_worker() {
    let r_home = discover_r_home();
    let directory = tempfile::tempdir().expect("fixture directory");
    let library = directory.path().join("library");
    fs::create_dir(&library).expect("library");
    let provider = package(
        directory.path(),
        "provider",
        "",
        "useDynLib(provider)\nexport(provided)\n",
        "provided <- function() 1L\n",
    );
    fs::create_dir(provider.join("src")).expect("provider sources");
    fs::write(
        provider.join("src/provider.c"),
        "#include <R_ext/Rdynload.h>\nstatic int value(void) { return 1; }\nvoid R_init_provider(DllInfo *dll) {\n  R_RegisterCCallable(\"provider\", \"value\", (DL_FUNC) value);\n}\n",
    )
    .expect("provider source");
    let consumer = package(
        directory.path(),
        "consumer",
        "Imports: provider\n",
        "useDynLib(consumer, C_consumed)\nimportFrom(provider, provided)\nexport(consumed)\n",
        "consumed <- function() .Call(C_consumed)\n",
    );
    fs::create_dir(consumer.join("src")).expect("consumer sources");
    fs::write(
        consumer.join("src/consumer.c"),
        "#include <Rinternals.h>\n#include <R_ext/Rdynload.h>\n__attribute__((constructor)) static void resolve(void) {\n  R_GetCCallable(\"provider\", \"value\");\n}\nSEXP C_consumed(void) { return R_NilValue; }\n",
    )
    .expect("consumer source");
    install_packages(&r_home, &[&provider], &library);
    install_packages(&r_home, &[&consumer], &library);
    let output = directory.path().join("analysis.json");
    let result = slinker(&[
        "analyze".as_ref(),
        "--json".as_ref(),
        "--lib".as_ref(),
        library.as_os_str(),
        "--output".as_ref(),
        output.as_os_str(),
        "consumer".as_ref(),
    ]);
    crate::common::assert_success(&result, "slinker analyze");
    let analysis = fs::read_to_string(output).expect("analysis");
    assert!(!analysis.contains("not provided by package"), "{analysis}");
}
