use crate::common::{assert_success, discover_r_home, install_packages, run_r, slinker, tree};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

const OWNER: &str = r"
secret <- function() 'owner'
fn <- function(x) UseMethod('fn')
fn.default <- function(x) secret()
fn.thing <- function(x) 'thing'
";

const BEHAVIOR: &str = r"
stopifnot(identical(root::use(1), 'owner'))
stopifnot(identical(root::use(structure(1, class = 'thing')), 'thing'))
";

struct Chain {
    directory: tempfile::TempDir,
}

impl Chain {
    fn new(imports: &str, namespace: &str, code: &str) -> Self {
        let chain = Self {
            directory: tempfile::tempdir().unwrap(),
        };
        chain.write(
            "owner",
            "",
            "export(fn)\nS3method(fn, default)\nS3method(fn, thing)\n",
            OWNER,
        );
        chain.write(
            "dep",
            "Imports: owner\n",
            "importFrom(owner, fn)\nexport(fn)\n",
            "unused <- function() 1\n",
        );
        chain.write(
            "mid",
            "Imports: dep\n",
            "import(dep)\nexport(fn)\n",
            "unused <- function() 1\n",
        );
        chain.write("root", imports, namespace, code);
        chain
    }

    fn path(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }

    fn write(&self, name: &str, imports: &str, namespace: &str, code: &str) {
        let root = self.path(name);
        fs::create_dir_all(root.join("R")).unwrap();
        fs::write(
            root.join("DESCRIPTION"),
            format!(
                "Package: {name}\nVersion: 1.0.0\nTitle: Fixture\nDescription: Tests re-exports.\nAuthors@R: person('A', 'B', email='a@example.com', role=c('aut','cre'))\nLicense: MIT\n{imports}"
            ),
        )
        .unwrap();
        fs::write(root.join("NAMESPACE"), namespace).unwrap();
        fs::write(root.join("R/code.R"), code).unwrap();
    }

    fn library(&self, name: &str, packages: &[&Path]) -> PathBuf {
        let library = self.path(name);
        fs::create_dir(&library).unwrap();
        install_packages(&discover_r_home(), packages, &library);
        library
    }

    fn assert_built_like_the_original(&self, external: Option<&str>) {
        let [owner, dep, mid, root] = ["owner", "dep", "mid", "root"].map(|name| self.path(name));
        let original = self.library("original", &[&owner, &dep, &mid, &root]);
        let output = self.path("generated");
        let mut arguments = vec![
            OsStr::new("build"),
            OsStr::new("--lib"),
            original.as_os_str(),
            OsStr::new("--output"),
            output.as_os_str(),
        ];
        if let Some(external) = external {
            arguments.extend([OsStr::new("--external"), OsStr::new(external)]);
        }
        arguments.push(root.as_os_str());
        assert_success(
            &slinker(&arguments),
            "build a program that uses a re-export",
        );
        let r = discover_r_home();
        run_r(&r, &original, BEHAVIOR);
        let alone: &[&Path] = if external.is_some() {
            &[&owner, &output]
        } else {
            &[&output]
        };
        run_r(&r, self.library("absent", alone), BEHAVIOR);
        let installed = self.library("installed", &[&owner, &dep, &mid, &output]);
        run_r(&r, &installed, BEHAVIOR);
        run_r(&r, &installed, &format!("loadNamespace('mid'); {BEHAVIOR}"));
    }
}

const QUALIFIED: (&str, &str) = (
    "",
    r"
use <- function(x) {
  called <- dep::fn(x)
  passed <- lapply(list(x), dep::fn)[[1]]
  through_two <- mid::fn(x)
  stopifnot(identical(called, passed), identical(called, through_two))
  called
}
",
);
const NAMED_IMPORT: (&str, &str) = (
    "importFrom(dep, fn)\nexport(fn)\n",
    "use <- function(x) fn(x)\n",
);
const WHOLE_IMPORT: (&str, &str) = ("import(mid)\n", "use <- function(x) fn(x)\n");

fn compare((directives, code): (&str, &str), external: Option<&str>) {
    Chain::new(
        "Imports: dep, mid\n",
        &format!("{directives}export(use)\n"),
        code,
    )
    .assert_built_like_the_original(external);
}

#[test]
fn a_qualified_re_export_comes_from_the_package_that_defines_it() {
    compare(QUALIFIED, None);
}

#[test]
fn an_imported_re_export_comes_from_the_package_that_defines_it() {
    compare(NAMED_IMPORT, None);
}

#[test]
fn a_re_export_of_a_whole_import_comes_from_the_package_that_defines_it() {
    compare(WHOLE_IMPORT, None);
}

#[test]
fn a_qualified_re_export_may_come_from_an_external_package() {
    compare(QUALIFIED, Some("owner"));
}

#[test]
fn an_imported_re_export_may_come_from_an_external_package() {
    compare(NAMED_IMPORT, Some("owner"));
}

#[test]
fn a_re_export_of_a_whole_import_may_come_from_an_external_package() {
    compare(WHOLE_IMPORT, Some("owner"));
}

#[test]
fn a_package_that_only_re_exports_still_runs_its_load_hook() {
    let chain = Chain::new(
        "Imports: dep\n",
        "importFrom(dep, fn)\nexport(use)\n",
        "use <- function(x) fn(x)\n",
    );
    chain.write(
        "dep",
        "Imports: owner\n",
        "importFrom(owner, fn)\nexport(fn)\n",
        "state <- new.env()\n.onLoad <- function(libname, pkgname) assign('hook', 'hook ran', envir = state)\n",
    );
    chain.assert_built_like_the_original(None);
    let code = tree(&chain.path("generated").join("R"))
        .into_iter()
        .map(|(_, contents)| String::from_utf8(contents).unwrap())
        .collect::<String>();
    assert!(code.contains("hook ran"));
}

#[test]
fn an_internal_lookup_of_a_re_export_blocks_because_r_does_not_find_it() {
    let chain = Chain::new(
        "Imports: dep\n",
        "export(use)\n",
        "use <- function(x) dep:::fn(x)\n",
    );
    let [owner, dep, root] = ["owner", "dep", "root"].map(|name| chain.path(name));
    let library = chain.library("original", &[&owner, &dep, &root]);
    run_r(
        &discover_r_home(),
        &library,
        "stopifnot(inherits(try(root::use(1), silent = TRUE), 'try-error'))",
    );
    let output = chain.path("generated");
    let result = slinker(&[
        OsStr::new("build"),
        OsStr::new("--lib"),
        library.as_os_str(),
        OsStr::new("--output"),
        output.as_os_str(),
        root.as_os_str(),
    ]);
    assert!(!result.status.success());
    assert!(!output.exists());
}
