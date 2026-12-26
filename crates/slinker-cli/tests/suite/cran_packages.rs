use crate::common::{discover_r_home, run_r_with_site_profile};
use slinker_core::WorkerExecutable;
use slinker_core::analysis::ANALYSIS_STACK_BYTES;
use slinker_core::cache::CacheLocation;
use slinker_core::package::PackageName;
use slinker_core::session::{SessionOptions, SourceSession};
use slinker_core::verify::{DEFAULT_TIME_LIMIT, Verdict, check_original, verify};
use std::ffi::OsStr;
use std::fs;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

#[test]
fn rebus_numbers_links_rebus_base() {
    LinkedSuite {
        package: "rebus.numbers",
        linked: &["rebus.base"],
        tests: Tests::Upstream,
    }
    .assert_links();
}

#[test]
fn rformatter_links_formatr() {
    LinkedSuite {
        package: "RFormatter",
        linked: &["formatR"],
        tests: Tests::Upstream,
    }
    .assert_links();
}

#[test]
fn cttvis_links_ctt() {
    LinkedSuite {
        package: "CTTvis",
        linked: &["CTT"],
        tests: Tests::Upstream,
    }
    .assert_links();
}

#[test]
fn covequal_links_rmtstat_and_corpcor() {
    LinkedSuite {
        package: "covequal",
        linked: &["RMTstat", "corpcor"],
        tests: Tests::Upstream,
    }
    .assert_links();
}

#[test]
fn transformer_links_attention() {
    LinkedSuite {
        package: "transformer",
        linked: &["attention"],
        tests: Tests::Upstream,
    }
    .assert_links();
}

#[test]
fn islandcodes_links_countrycode() {
    LinkedSuite {
        package: "islandcodes",
        linked: &["countrycode"],
        tests: Tests::Upstream,
    }
    .assert_links();
}

#[test]
fn httpconditions_links_whisker() {
    LinkedSuite {
        package: "httpconditions",
        linked: &["whisker"],
        tests: Tests::Upstream,
    }
    .assert_links();
}

#[test]
fn rslurm_blocks_on_escaping_namespaces() {
    LinkedSuite {
        package: "rslurm",
        linked: &["whisker"],
        tests: Tests::Upstream,
    }
    .assert_blocks(&[
        "UnsupportedRootTransformation in rslurm::slurm_call: namespace value escapes",
    ]);
}

#[test]
fn represtools_blocks_on_evaluated_code() {
    LinkedSuite {
        package: "represtools",
        linked: &["whisker"],
        tests: Tests::Upstream,
    }
    .assert_blocks(&[
        "DynamicLookup in represtools::NamesToObjects: get0()",
        "SemanticAmbiguity in represtools::Analyze: eval()",
        "SemanticAmbiguity in represtools::Cook: eval()",
        "SemanticAmbiguity in represtools::Present: eval()",
    ]);
}

#[test]
fn qrcode_blocks_on_unselected_optional_package_availability() {
    LinkedSuite {
        package: "qrcode",
        linked: &["assertthat"],
        tests: Tests::Unchecked,
    }
    .assert_blocks(&[
        "OptionalAvailability in qrcode::generate_svg.qr_logo: reachable code depends on whether unselected optional package `knitr` is installed",
        "OptionalAvailability in qrcode::read_logo: reachable code depends on whether unselected optional package `png` is installed",
        "OptionalAvailability in qrcode::validate_qr: reachable code depends on whether unselected optional package `httr` is installed",
    ]);
}

#[test]
fn pkgcond_blocks_on_computed_scope_lookups() {
    LinkedSuite {
        package: "pkgcond",
        linked: &["assertthat"],
        tests: Tests::Unchecked,
    }
    .assert_blocks(&[
        "DynamicLookup in pkgcond::find_scope: exists() looks up a name that is not a static string",
        "DynamicLookup in pkgcond::find_scope: get() looks up a name that is not a static string",
    ]);
}

#[test]
fn doubt_blocks_on_a_computed_lookup() {
    LinkedSuite {
        package: "doubt",
        linked: &["unglue"],
        tests: Tests::Unchecked,
    }
    .assert_blocks(&[
        "DynamicLookup in doubt::?: get() looks up a name that is not a static string",
    ]);
}

#[test]
fn config_blocks_on_code_it_evaluates() {
    LinkedSuite {
        package: "config",
        linked: &["yaml"],
        tests: Tests::Unchecked,
    }
    .assert_blocks(&[
        "EnvironmentMutation in config::get: runtime closure or environment construction is not established",
        "SemanticAmbiguity in config::get: eval() executable code and environment are not established",
    ]);
}

#[test]
fn here_blocks_on_evaluated_rprojroot_code() {
    LinkedSuite {
        package: "here",
        linked: &["rprojroot"],
        tests: Tests::WithScript(
            r#"
                dir.create(file.path(tempdir(), "project", "analysis"), recursive = TRUE)
                project <- normalizePath(file.path(tempdir(), "project"), winslash = "/")
                file.create(file.path(project, ".here"))
                writeLines("", file.path(project, "analysis", "report.R"))
                setwd(file.path(project, "analysis"))
                library(here)
                stopifnot(identical(normalizePath(here(), winslash = "/"), project))
                stopifnot(identical(here("data", "x.csv"), file.path(here(), "data", "x.csv")))
                stopifnot(grepl("contains a file '.here'", paste(capture.output(dr_here(), type = "message"), collapse = "\n"), fixed = TRUE))
                i_am("analysis/report.R")
                stopifnot(identical(normalizePath(here(), winslash = "/"), project))
                cat(basename(here()), here("a", "b") == file.path(here(), "a", "b"), "\n")
                "#,
        ),
    }
    .assert_blocks(&["SemanticAmbiguity in rprojroot::has_file: eval()"]);
}

#[test]
fn voucher_blocks_on_unproven_cli_and_fs_behavior() {
    let mut expected = vec![
        "DynamicLookup in cli::find_function_symbol: exists() looks up a name that is not a static string",
        "DynamicLookup in fs::register_s3_method: get() looks up a name that is not a static string",
        "asNamespace() with an unproven namespace name",
        "getNamespaceVersion() with a dynamic package name can name a Linked package",
        "UnknownNativeEffects in cli: native component `cli` has unanalyzed C-to-R callbacks",
    ];
    if !cfg!(target_os = "linux") {
        expected.push(
            "UnknownNativeEffects in fs: native component `fs` has unanalyzed C-to-R callbacks",
        );
    }
    LinkedSuite {
        package: "voucher",
        linked: &["cli", "fs"],
        tests: Tests::Unchecked,
    }
    .assert_blocks(&expected);
}

struct LinkedSuite<'a> {
    package: &'a str,
    linked: &'a [&'a str],
    tests: Tests<'a>,
}

enum Tests<'a> {
    Upstream,
    WithScript(&'a str),
    Unchecked,
}

struct Provisioned {
    source: PathBuf,
    options: SessionOptions,
}

impl LinkedSuite<'_> {
    fn assert_blocks(&self, expected: &[&str]) {
        let r_home = discover_r_home();
        let provisioned = self.provision(&r_home);
        if !matches!(self.tests, Tests::Unchecked) {
            on_analysis_stack(|| {
                check_original(
                    &provisioned.source,
                    &provisioned.options,
                    r_home.clone(),
                    DEFAULT_TIME_LIMIT,
                )
            })
            .unwrap_or_else(|error| panic!("{}: {error}", self.package));
        }
        let work = tempfile::tempdir().expect("work directory");
        let output = work.path().join(self.package);
        let error = on_analysis_stack(|| {
            SourceSession::prepare(&provisioned.source, &provisioned.options, r_home)?
                .build(&output)
        })
        .expect_err(self.package)
        .to_string();
        assert!(error.contains("build preflight failed"), "{error}");
        assert!(
            !output.exists(),
            "a blocked build published {}",
            output.display()
        );
        for blocker in expected {
            assert!(
                error.contains(blocker),
                "missing blocker `{blocker}`:\n{error}"
            );
        }
    }

    fn assert_links(&self) {
        let r_home = discover_r_home();
        let provisioned = self.provision(&r_home);
        let report = on_analysis_stack(|| {
            verify(
                &provisioned.source,
                &provisioned.options,
                r_home,
                DEFAULT_TIME_LIMIT,
            )
        })
        .unwrap_or_else(|error| panic!("{}: {error}", self.package));
        for linked in self.linked {
            assert!(
                report
                    .removed()
                    .iter()
                    .any(|removed| removed.package.as_str() == *linked),
                "{} still needs {linked}",
                self.package
            );
        }
        for state in report.states() {
            assert_eq!(state.difference, None, "{} {}", self.package, state.state);
            assert!(state.excluded.is_empty(), "{:?}", state.excluded);
        }
        assert_eq!(report.verdict(), Verdict::Same);
    }

    fn provision(&self, r_home: &Path) -> Provisioned {
        let cache = cache(self.package);
        let external = cache.join("external");
        let source =
            fixture(self.package).unwrap_or_else(|| cache.join("source").join(self.package));
        let library = cache.join("library");
        run_r_with_site_profile(
            r_home,
            &format!(
                r#"
                package <- {package}
                linked <- {linked}
                if (identical(unname(getOption("repos")["CRAN"]), "@CRAN@")) {{
                  options(repos = c(CRAN = "https://cloud.r-project.org"))
                }}
                db <- available.packages()
                if (file.exists(file.path({source}, "DESCRIPTION")) && !package %in% rownames(db)) {{
                  local <- read.dcf(file.path({source}, "DESCRIPTION"), fields = colnames(db))
                  rownames(local) <- package
                  db <- rbind(db, local)
                }}
                base <- c(rownames(installed.packages(priority = "base")), "R")
                fields <- c("Depends", "Imports", "LinkingTo")
                closure <- function(packages) {{
                  found <- tools::package_dependencies(packages, db = db, which = fields, recursive = TRUE)
                  setdiff(unique(c(packages, unlist(found))), base)
                }}
                installed <- function(library) rownames(installed.packages(library, noCache = TRUE))
                available <- installed.packages(.libPaths(), noCache = TRUE)[, "LibPath"]
                provide <- function(library, required, optional = character()) {{
                  dir.create(library, recursive = TRUE, showWarnings = FALSE)
                  .libPaths(c(library, .libPaths()))
                  wanted <- setdiff(union(required, optional), installed(library))
                  present <- intersect(wanted, names(available))
                  file.copy(file.path(available[present], present), library, recursive = TRUE)
                  missing <- setdiff(wanted, installed(library))
                  if (length(missing)) install.packages(missing, lib = library, dependencies = FALSE)
                  absent <- setdiff(required, installed(library))
                  if (length(absent)) stop("could not install: ", toString(absent))
                }}
                hard <- setdiff(closure(package), package)
                stopifnot(all(linked %in% hard))
                external <- setdiff(hard, linked)
                suggests <- intersect(tools::package_dependencies(package, db = db, which = "Suggests")[[1]], rownames(db))
                usable <- suggests[!vapply(
                  tools::package_dependencies(suggests, db = db, which = fields, recursive = TRUE),
                  function(dependencies) any(linked %in% dependencies),
                  logical(1)
                )]
                provide({library}, union(hard, closure("testthat")), closure(usable))
                if (!file.exists(file.path({source}, "DESCRIPTION"))) {{
                  tarball <- download.packages(package, tempdir(), type = "source")[1, 2]
                  untar(tarball, exdir = dirname({source}))
                }}
                script <- {script}
                if (nzchar(script)) writeLines(script, file.path({source}, "tests", "slinker.R"))
                writeLines(external, {external})
                "#,
                package = r_string(self.package),
                linked = r_vector(self.linked),
                library = r_string(&library),
                source = r_string(&source),
                script = match self.tests {
                    Tests::WithScript(script) => r_text(script),
                    Tests::Upstream | Tests::Unchecked => r_text(""),
                },
                external = r_string(&external),
            ),
        );
        let external = fs::read_to_string(&external)
            .expect("External dependency list")
            .lines()
            .map(PackageName::from)
            .collect();
        Provisioned {
            source,
            options: SessionOptions {
                libraries: vec![library],
                external,
                linked: Vec::new(),
                private_options: Vec::new(),
                threads: NonZeroUsize::new(4).expect("nonzero"),
                cache: CacheLocation::Directory(cache.join("analysis")),
                worker_executable: WorkerExecutable::Standalone(
                    env!("CARGO_BIN_EXE_slinker").into(),
                ),
                native_summaries: None,
            },
        }
    }
}

fn on_analysis_stack<T: Send>(work: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(ANALYSIS_STACK_BYTES)
            .spawn_scoped(scope, work)
            .expect("analysis thread")
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

fn cache(package: &str) -> PathBuf {
    Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("cran")
        .join(package)
}

fn fixture(package: &str) -> Option<PathBuf> {
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(package);
    source.is_dir().then_some(source)
}

fn r_string(value: impl AsRef<OsStr>) -> String {
    r_text(&value.as_ref().to_string_lossy().replace('\\', "/"))
}

fn r_text(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

fn r_vector(values: &[&str]) -> String {
    format!(
        "c({})",
        values.iter().map(r_string).collect::<Vec<_>>().join(", ")
    )
}
