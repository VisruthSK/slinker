use crate::common::{
    assert_success, discover_r_home, install_package_using, run_r_output, run_r_with_site_profile,
    slinker,
};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};

#[test]
fn rebus_numbers_links_rebus_base() {
    LinkedSuite {
        package: "rebus.numbers",
        linked: &["rebus.base"],
        checks: &[Check::Testthat],
    }
    .assert_links();
}

#[test]
fn rformatter_links_formatr() {
    LinkedSuite {
        package: "RFormatter",
        linked: &["formatR"],
        checks: &[Check::Testthat],
    }
    .assert_links();
}

#[test]
fn cttvis_links_ctt() {
    LinkedSuite {
        package: "CTTvis",
        linked: &["CTT"],
        checks: &[Check::Testthat],
    }
    .assert_links();
}

#[test]
fn covequal_links_rmtstat_and_corpcor() {
    LinkedSuite {
        package: "covequal",
        linked: &["RMTstat", "corpcor"],
        checks: &[Check::Testthat],
    }
    .assert_links();
}

#[test]
fn transformer_links_attention() {
    LinkedSuite {
        package: "transformer",
        linked: &["attention"],
        checks: &[Check::Testthat],
    }
    .assert_links();
}

#[test]
fn islandcodes_links_countrycode() {
    LinkedSuite {
        package: "islandcodes",
        linked: &["countrycode"],
        checks: &[Check::Testthat],
    }
    .assert_links();
}

#[test]
fn httpconditions_links_whisker() {
    LinkedSuite {
        package: "httpconditions",
        linked: &["whisker"],
        checks: &[Check::Testthat],
    }
    .assert_links();
}

#[test]
fn rslurm_blocks_on_escaping_namespaces() {
    LinkedSuite {
        package: "rslurm",
        linked: &["whisker"],
        checks: &[Check::Testthat],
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
        checks: &[Check::Testthat],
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
        checks: &[],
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
        checks: &[],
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
        checks: &[],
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
        checks: &[],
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
        checks: &[
            Check::Testthat,
            Check::Script(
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
        ],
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
        checks: &[],
    }
    .assert_blocks(&expected);
}

struct LinkedSuite<'a> {
    package: &'a str,
    linked: &'a [&'a str],
    checks: &'a [Check<'a>],
}

enum Check<'a> {
    Testthat,
    Script(&'a str),
}

#[derive(Clone, Copy, Debug)]
enum State {
    Absent,
    Installed,
    Loaded,
}

struct Provisioned {
    source: PathBuf,
    dependencies: PathBuf,
    runtime: PathBuf,
    testing: PathBuf,
    external: Vec<String>,
}

impl LinkedSuite<'_> {
    fn build(&self, provisioned: &Provisioned, output: &Path) -> std::process::Output {
        let external = provisioned.external.join(",");
        let mut arguments = vec![
            OsStr::new("build"),
            provisioned.source.as_os_str(),
            OsStr::new("--lib"),
            provisioned.dependencies.as_os_str(),
            OsStr::new("--output"),
            output.as_os_str(),
        ];
        if !external.is_empty() {
            arguments.extend([OsStr::new("--external"), OsStr::new(&external)]);
        }
        slinker(&arguments)
    }

    fn assert_blocks(&self, expected: &[&str]) {
        let r_home = discover_r_home();
        let provisioned = self.provision(&r_home);
        self.assert_original(&r_home, &provisioned);
        let work = tempfile::tempdir().expect("work directory");
        let output = work.path().join(self.package);
        let result = self.build(&provisioned, &output);
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(!result.status.success(), "{} built: {stderr}", self.package);
        assert!(stderr.contains("build preflight failed"), "{stderr}");
        assert!(
            !output.exists(),
            "a blocked build published {}",
            output.display()
        );
        for blocker in expected {
            assert!(
                stderr.contains(blocker),
                "missing blocker `{blocker}`:\n{stderr}"
            );
        }
    }

    fn assert_links(&self) {
        let r_home = discover_r_home();
        let provisioned = self.provision(&r_home);
        let expected = self.assert_original(&r_home, &provisioned);
        assert!(!expected.is_empty(), "{} has no checks", self.package);
        let work = tempfile::tempdir().expect("work directory");
        let output = work.path().join(self.package);
        assert_success(&self.build(&provisioned, &output), self.package);
        let linked = work.path().join("library");
        fs::create_dir(&linked).expect("linked library");
        install_package_using(&r_home, &output, &linked, provisioned.runtime.as_os_str());
        for state in [State::Absent, State::Installed, State::Loaded] {
            let mut libraries = vec![&linked, &provisioned.runtime, &provisioned.testing];
            if !matches!(state, State::Absent) {
                libraries.push(&provisioned.dependencies);
            }
            let libraries = std::env::join_paths(libraries).expect("library path");
            for (check, expected) in self.checks.iter().zip(&expected) {
                let result =
                    self.check_result(&r_home, libraries.clone(), state, check, &provisioned);
                assert_eq!(&result, expected, "{} {state:?}", self.package);
            }
        }
    }

    fn assert_original(&self, r_home: &Path, provisioned: &Provisioned) -> Vec<String> {
        if self.checks.is_empty() {
            return Vec::new();
        }
        let work = tempfile::tempdir().expect("original oracle directory");
        let original = work.path().join("library");
        fs::create_dir(&original).expect("original library");
        install_package_using(
            r_home,
            &provisioned.source,
            &original,
            provisioned.dependencies.as_os_str(),
        );
        let libraries = std::env::join_paths([
            &original,
            &provisioned.runtime,
            &provisioned.testing,
            &provisioned.dependencies,
        ])
        .expect("oracle library path");
        self.checks
            .iter()
            .map(|check| {
                let [installed, loaded] = [State::Installed, State::Loaded].map(|state| {
                    self.check_result(r_home, libraries.clone(), state, check, provisioned)
                });
                assert_eq!(
                    installed, loaded,
                    "{} original behavior depends on preloading",
                    self.package
                );
                installed
            })
            .collect()
    }

    fn check_result(
        &self,
        r_home: &Path,
        libraries: OsString,
        state: State,
        check: &Check<'_>,
        provisioned: &Provisioned,
    ) -> String {
        let work = tempfile::tempdir().expect("check directory");
        let summary = work.path().join("summary.csv");
        let stdout = self.run_check(
            r_home,
            libraries,
            state,
            check,
            &self_tests(&provisioned.source),
            &summary,
        );
        match check {
            Check::Testthat => fs::read_to_string(summary).expect("test summary"),
            Check::Script(_) => stdout,
        }
    }

    fn run_check(
        &self,
        r_home: &Path,
        libraries: OsString,
        state: State,
        check: &Check<'_>,
        tests: &Path,
        summary: &Path,
    ) -> String {
        let body = match check {
            Check::Testthat => format!(
                r#"
                Sys.setenv(NOT_CRAN = "true")
                results <- as.data.frame(testthat::test_dir(
                  {tests},
                  package = {package},
                  load_package = "installed",
                  stop_on_failure = TRUE,
                  reporter = "summary"
                ))
                write.csv(results[c("file", "test", "nb", "failed", "skipped", "error")], {summary}, row.names = FALSE)
                "#,
                tests = r_string(tests),
                package = r_string(self.package),
                summary = r_string(summary),
            ),
            Check::Script(script) => (*script).to_owned(),
        };
        let setup = match state {
            State::Absent => format!(
                "stopifnot(!any(nzchar(vapply({linked}, function(p) system.file(package = p), \"\"))))",
                linked = r_vector(self.linked)
            ),
            State::Installed => format!(
                "stopifnot(nzchar(vapply({linked}, function(p) system.file(package = p), \"\")), !any(vapply({linked}, isNamespaceLoaded, TRUE)))",
                linked = r_vector(self.linked)
            ),
            State::Loaded => format!(
                "invisible(lapply({linked}, loadNamespace))",
                linked = r_vector(self.linked)
            ),
        };
        let output = run_r_output(r_home, libraries, &format!("{setup}\n{body}"));
        assert_success(
            &output,
            &format!("{} check with Linked {state:?}", self.package),
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn provision(&self, r_home: &Path) -> Provisioned {
        let cache = cache(self.package);
        let external = cache.join("external");
        let provisioned = Provisioned {
            source: fixture(self.package)
                .unwrap_or_else(|| cache.join("source").join(self.package)),
            dependencies: cache.join("dependencies"),
            runtime: cache.join("runtime"),
            testing: cache.join("testing"),
            external: Vec::new(),
        };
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
                runtime <- closure(external)
                overlap <- intersect(runtime, linked)
                if (length(overlap)) stop("the runtime needs Linked packages: ", toString(overlap))
                suggests <- intersect(tools::package_dependencies(package, db = db, which = "Suggests")[[1]], rownames(db))
                usable <- suggests[!vapply(
                  tools::package_dependencies(suggests, db = db, which = fields, recursive = TRUE),
                  function(dependencies) any(linked %in% dependencies),
                  logical(1)
                )]
                testing <- setdiff(closure("testthat"), runtime)
                provide({dependencies}, hard)
                provide({runtime_library}, runtime)
                provide({testing_library}, setdiff(testing, linked), setdiff(closure(usable), c(runtime, testing, linked)))
                if (!file.exists(file.path({source}, "DESCRIPTION"))) {{
                  tarball <- download.packages(package, tempdir(), type = "source")[1, 2]
                  untar(tarball, exdir = dirname({source}))
                }}
                writeLines(external, {external})
                "#,
                package = r_string(self.package),
                linked = r_vector(self.linked),
                dependencies = r_string(&provisioned.dependencies),
                runtime_library = r_string(&provisioned.runtime),
                testing_library = r_string(&provisioned.testing),
                source = r_string(&provisioned.source),
                external = r_string(&external),
            ),
        );
        Provisioned {
            external: fs::read_to_string(&external)
                .expect("External dependency list")
                .lines()
                .map(str::to_owned)
                .collect(),
            ..provisioned
        }
    }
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

fn self_tests(source: &Path) -> PathBuf {
    source.join("tests").join("testthat")
}

fn r_string(value: impl AsRef<OsStr>) -> String {
    let value = value.as_ref().to_string_lossy().replace('\\', "/");
    format!("\"{}\"", value.replace('"', "\\\""))
}

fn r_vector(values: &[&str]) -> String {
    format!(
        "c({})",
        values.iter().map(r_string).collect::<Vec<_>>().join(", ")
    )
}
