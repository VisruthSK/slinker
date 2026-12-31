use crate::common::installed_packages::{InstallSettings, run_install};
use crate::common::{assert_success, discover_r_home, install_package, run_r, run_r_output, tree};
use std::fs;
use std::path::{Path, PathBuf};

const DESCRIPTION: &str = "Package: reused\nVersion: 1.0.0\nTitle: Fixture\nDescription: Every part of an installed package.\nAuthors@R: person('A', 'B', email='a@example.com', role=c('aut','cre'))\nLicense: MIT\nEncoding: UTF-8\nLazyData: true\nImports: tools\n";
const NAMESPACE: &str =
    "export(shown, answer)\nS3method(format, reused)\nimportFrom(tools, toTitleCase)\n";
const CODE: &str = "answer <- 42\nshown <- function(x) {\n  # kept comment\n  toTitleCase(hidden(x))\n}\nhidden <- function(x) paste(x, stored)\nformat.reused <- function(x, ...) 'formatted'\n";
const PARTS: &str = r"
library(reused)
namespace <- asNamespace('reused')
built <- packageDescription('reused')$Built
stopifnot(
  identical(shown('word'), 'Word Saved'),
  identical(format(structure(1, class = 'reused')), 'formatted'),
  identical(sort(getNamespaceExports('reused')), c('answer', 'shown')),
  identical(reused::numbers$n, 1:3),
  any(grepl('<bytecode', capture.output(print(shown)), fixed = TRUE)),
  startsWith(built, paste0('R ', getRversion())),
  identical(readRDS(system.file('Meta', 'package.rds', package = 'reused'))$Built$R, getRversion()),
  identical(readLines(system.file('note.txt', package = 'reused')), 'installed file')
)
";
const KEPT_SOURCE: &str =
    "stopifnot(any(grepl('# kept comment', as.character(attr(reused::shown, 'srcref')))))";
const SAME_STORED_OBJECTS: &str = r"
environments <- new.env()
hook <- function(name) {
  if (!exists(name, envir = environments, inherits = FALSE)) {
    assign(name, new.env(), envir = environments)
  }
  get(name, envir = environments, inherits = FALSE)
}
stored_objects <- function(library, database) {
  base <- file.path(library, 'reused', database)
  index <- readRDS(paste0(base, '.rdx'))
  data <- paste0(base, '.rdb')
  bytes <- readBin(data, 'raw', file.size(data))
  lapply(c(index$variables, index$references), function(key) {
    object <- lazyLoadDBfetch(key, data, index$compressed, hook)
    if (is.list(object) && is.list(object$bindings) && 'path' %in% names(object$bindings)) {
      object$bindings$path <- NULL
      return(object)
    }
    bytes[key[1] + seq_len(key[2])]
  })
}
for (database in c('R/reused', 'R/sysdata', 'data/Rdata')) {
  objects <- lapply(libraries, stored_objects, database)
  stopifnot(length(objects[[1]]) > 0, identical(objects[[1]], objects[[2]]))
}
";

fn write_source(r_home: &Path, source: &Path) {
    for directory in ["R", "data", "inst"] {
        fs::create_dir_all(source.join(directory)).expect("package directory");
    }
    fs::write(source.join("DESCRIPTION"), DESCRIPTION).expect("DESCRIPTION");
    fs::write(source.join("NAMESPACE"), NAMESPACE).expect("NAMESPACE");
    fs::write(source.join("R/code.R"), CODE).expect("R code");
    fs::write(source.join("data/numbers.csv"), "n\n1\n2\n3\n").expect("data set");
    fs::write(source.join("inst/note.txt"), "installed file\n").expect("installed file");
    let sysdata = source.join("R/sysdata.rda");
    let sysdata = sysdata.to_string_lossy().replace('\\', "/");
    run_r(
        r_home,
        "",
        &format!("stored <- 'saved'; save(stored, file = '{sysdata}')"),
    );
}

fn files_without_build_time_or_stored_objects(library: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    tree(&library.join("reused"))
        .into_iter()
        .filter(|(path, _)| {
            path != Path::new("Meta/package.rds")
                && !path
                    .extension()
                    .is_some_and(|extension| extension == "rdb" || extension == "rdx")
        })
        .map(|(path, contents)| {
            if path != Path::new("DESCRIPTION") {
                return (path, contents);
            }
            let description = String::from_utf8(contents).expect("DESCRIPTION");
            let kept = description
                .lines()
                .filter(|line| !line.starts_with("Built:"))
                .collect::<Vec<_>>()
                .join("\n");
            (path, kept.into_bytes())
        })
        .collect()
}

#[test]
fn a_reused_install_matches_a_new_one_until_the_source_changes() {
    let r_home = discover_r_home();
    let work = tempfile::tempdir().expect("work directory");
    let source = work.path().join("reused");
    write_source(&r_home, &source);
    let library = |name: &str| {
        let library = work.path().join(name);
        fs::create_dir(&library).expect("library");
        library
    };
    let install_through_store = |name: &str| {
        let library = library(name);
        install_package(&r_home, &source, &library);
        library
    };

    let stored = install_through_store("stored");
    let reused = install_through_store("reused-library");
    let fresh = library("fresh");
    run_install(&r_home, &[&source], &fresh, &InstallSettings::default());
    assert_eq!(tree(&stored), tree(&reused));
    assert_eq!(
        files_without_build_time_or_stored_objects(&reused),
        files_without_build_time_or_stored_objects(&fresh)
    );
    let r_path = |path: &Path| path.to_string_lossy().replace('\\', "/");
    run_r(
        &r_home,
        "",
        &format!(
            "libraries <- c('{}', '{}')\n{SAME_STORED_OBJECTS}",
            r_path(&reused),
            r_path(&fresh)
        ),
    );
    for library in [&reused, &fresh] {
        run_r(&r_home, library, PARTS);
    }

    fs::write(
        source.join("DESCRIPTION"),
        format!("{DESCRIPTION}KeepSource: true\n"),
    )
    .expect("changed DESCRIPTION");
    fs::write(
        source.join("R/code.R"),
        CODE.replace("answer <- 42", "answer <- 43"),
    )
    .expect("changed R code");
    install_through_store("changed-stored");
    let changed = install_through_store("changed");
    run_r(&r_home, &changed, PARTS);
    run_r(&r_home, &changed, KEPT_SOURCE);
    run_r(
        &r_home,
        &changed,
        "stopifnot(identical(reused::answer, 43))",
    );
}

#[test]
fn a_package_whose_code_reads_the_clock_is_always_installed_again() {
    let r_home = discover_r_home();
    let work = tempfile::tempdir().expect("work directory");
    let source = work.path().join("reused");
    write_source(&r_home, &source);
    fs::write(
        source.join("R/code.R"),
        format!("{CODE}made <- as.numeric(Sys.time())\n"),
    )
    .expect("R code");
    let time_made = |name: &str| {
        let library = work.path().join(name);
        fs::create_dir(&library).expect("library");
        install_package(&r_home, &source, &library);
        let output = run_r_output(&r_home, &library, "cat(format(reused:::made, digits = 17))");
        assert_success(&output, "read the time");
        output.stdout
    };
    assert_ne!(time_made("first"), time_made("second"));
}
