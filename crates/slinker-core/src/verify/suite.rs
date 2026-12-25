use super::VerifyError;
use super::library::RemovedPackage;
use super::process::{Finished, run_within};
use crate::filesystem::copy_followed;
use crate::package::PackageName;
use regex::{Captures, Regex};
use serde::Serialize;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;
use std::time::Duration;

const RUN: &str = include_str!("run.R");
const USES: &str = include_str!("uses.R");

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Absent,
    Installed,
    Loaded,
}

impl State {
    pub const ALL: [Self; 3] = [Self::Absent, Self::Installed, Self::Loaded];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Absent => "absent",
            Self::Installed => "installed",
            Self::Loaded => "loaded",
        }
    }
}

impl fmt::Display for State {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Expectation {
    pub file: String,
    pub test: String,
    pub kind: String,
    pub message: String,
}

impl Expectation {
    pub(super) fn is_skip(&self) -> bool {
        self.kind == "skip"
    }

    fn failed(&self) -> bool {
        matches!(self.kind.as_str(), "failure" | "error")
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Evidence {
    Expectations(Vec<Expectation>),
    Output {
        expressions: usize,
        stdout: String,
        stderr: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ScriptRun {
    pub script: String,
    #[serde(flatten)]
    pub evidence: Evidence,
    pub error: Option<String>,
    pub loaded_package: bool,
}

impl ScriptRun {
    pub(super) fn failure(&self) -> Option<String> {
        if let Evidence::Expectations(expectations) = &self.evidence
            && let Some(failed) = expectations.iter().find(|each| each.failed())
        {
            return Some(format!(
                "{} in {}, test `{}`: {}",
                failed.kind, failed.file, failed.test, failed.message
            ));
        }
        self.error
            .as_ref()
            .map(|error| format!("{}: {error}", self.script))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Script,
    Support,
    File,
    Test,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Exclusion {
    pub scope: Scope,
    pub path: String,
    pub test: Option<String>,
    pub package: PackageName,
}

impl Exclusion {
    pub(super) fn covers_script(&self, script: &str) -> bool {
        self.scope == Scope::Script && self.path == script
    }

    pub(super) fn covers(&self, expectation: &Expectation) -> bool {
        let same_file = self.path.rsplit('/').next() == Some(expectation.file.as_str());
        match self.scope {
            Scope::Script => false,
            Scope::Support => true,
            Scope::File => same_file,
            Scope::Test => same_file && self.test.as_ref() == Some(&expectation.test),
        }
    }
}

impl fmt::Display for Exclusion {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.path)?;
        if let Some(test) = &self.test {
            write!(formatter, ", test `{test}`")?;
        }
        write!(formatter, " uses `{}`", self.package)
    }
}

pub(super) struct Suite<'a> {
    pub(super) r_home: &'a Path,
    pub(super) package: &'a str,
    pub(super) tests: PathBuf,
    pub(super) work: &'a Path,
    pub(super) time_limit: Duration,
}

pub(super) struct Runtime<'a> {
    pub(super) package: &'static str,
    pub(super) root_library: &'a Path,
    pub(super) libraries: Vec<PathBuf>,
    pub(super) removed: &'a [RemovedPackage],
    pub(super) state: State,
}

struct Execution {
    output: Finished,
    records: Option<Vec<Vec<String>>>,
}

impl Suite<'_> {
    pub(super) fn scripts(&self) -> Result<Vec<String>, VerifyError> {
        let mut scripts = Vec::new();
        if self.tests.is_dir() {
            for entry in fs::read_dir(&self.tests)? {
                let entry = entry?;
                let name = entry.file_name().to_string_lossy().into_owned();
                if entry.file_type()?.is_file() && (name.ends_with(".R") || name.ends_with(".r")) {
                    scripts.push(name);
                }
            }
        }
        if scripts.is_empty() {
            return Err(VerifyError::NoTests(
                "the package has no R scripts in `tests`".into(),
            ));
        }
        scripts.sort();
        Ok(scripts)
    }

    pub(super) fn run(&self, runtime: &Runtime<'_>) -> Result<Vec<ScriptRun>, VerifyError> {
        self.scripts()?
            .into_iter()
            .map(|script| self.run_script(runtime, script))
            .collect()
    }

    fn run_script(&self, runtime: &Runtime<'_>, script: String) -> Result<ScriptRun, VerifyError> {
        let libraries = runtime
            .libraries
            .iter()
            .map(|library| r_string(&library.to_string_lossy()));
        let removed = runtime
            .removed
            .iter()
            .map(|removed| r_string(&removed.package));
        let execution = self.evaluate(
            RUN,
            &[
                r_string(self.package),
                r_vector(libraries),
                r_vector(removed),
                r_string(runtime.state.as_str()),
                r_string(&script),
            ],
            &runtime.libraries,
        )?;
        let Some(execution) = execution else {
            return Err(VerifyError::TimedOut {
                package: runtime.package,
                state: runtime.state,
                script,
                limit: self.time_limit,
            });
        };
        let clean = |text: &str| normalize(text, runtime.root_library);
        let output = |expressions| Evidence::Output {
            expressions,
            stdout: clean(&String::from_utf8_lossy(&execution.output.stdout)),
            stderr: clean(&String::from_utf8_lossy(&execution.output.stderr)),
        };
        let Some(records) = &execution.records else {
            return Ok(ScriptRun {
                script,
                evidence: output(0),
                error: Some(format!(
                    "R stopped before the script finished ({})",
                    execution.output.status
                )),
                loaded_package: false,
            });
        };
        let invalid = |message| VerifyError::InvalidRun {
            state: runtime.state,
            message,
        };
        let expected = dunce::canonicalize(runtime.root_library.join(self.package))?;
        let mut expectations = Vec::new();
        let mut uses_testthat = false;
        let mut expressions = 0;
        let mut loaded_package = false;
        let mut error = None;
        for record in records {
            let fields: Vec<&str> = record.iter().map(String::as_str).collect();
            match fields.as_slice() {
                ["invalid", message] => return Err(invalid((*message).to_owned())),
                ["root", path] => {
                    if dunce::canonicalize(path)? != expected {
                        return Err(invalid(format!(
                            "the tests loaded `{}` from {path} instead of {}",
                            self.package,
                            expected.display()
                        )));
                    }
                    loaded_package = true;
                }
                ["testthat"] => uses_testthat = true,
                ["expressions", count] => {
                    expressions = count.parse().map_err(|_| malformed(record))?;
                }
                ["error", message] => error = Some(clean(message)),
                ["expectation", file, test, kind, message] => expectations.push(Expectation {
                    file: (*file).to_owned(),
                    test: (*test).to_owned(),
                    kind: (*kind).to_owned(),
                    message: clean(message),
                }),
                _ => return Err(malformed(record)),
            }
        }
        Ok(ScriptRun {
            script,
            evidence: if uses_testthat {
                Evidence::Expectations(expectations)
            } else {
                output(expressions)
            },
            error,
            loaded_package,
        })
    }

    pub(super) fn uses(&self, removed: &[RemovedPackage]) -> Result<Vec<Exclusion>, VerifyError> {
        let names = removed.iter().map(|removed| r_string(&removed.package));
        let execution = self
            .evaluate(USES, &[r_vector(names)], &[])?
            .ok_or_else(|| {
                VerifyError::Runner("reading the package's tests took too long".into())
            })?;
        let records = execution.records.ok_or_else(|| {
            VerifyError::Runner(format!(
                "could not read the package's tests:\n{}",
                String::from_utf8_lossy(&execution.output.stderr)
            ))
        })?;
        records
            .iter()
            .map(|record| {
                let [scope, path, test, package] = record.as_slice() else {
                    return Err(malformed(record));
                };
                let scope = match scope.as_str() {
                    "script" => Scope::Script,
                    "support" => Scope::Support,
                    "file" => Scope::File,
                    "test" => Scope::Test,
                    _ => return Err(malformed(record)),
                };
                Ok(Exclusion {
                    scope,
                    path: path.clone(),
                    test: (scope == Scope::Test).then(|| test.clone()),
                    package: PackageName::from(package.as_str()),
                })
            })
            .collect()
    }

    fn evaluate(
        &self,
        function: &str,
        arguments: &[String],
        libraries: &[PathBuf],
    ) -> Result<Option<Execution>, VerifyError> {
        let run = tempfile::Builder::new()
            .prefix("run-")
            .tempdir_in(self.work)?;
        let tests = self.work.join("tests");
        if tests.exists() {
            fs::remove_dir_all(&tests)?;
        }
        copy_followed(&self.tests, &tests)?;
        let record = run.path().join("record.txt");
        let program = run.path().join("run.R");
        fs::write(
            &program,
            format!(
                "({function})({}, {})\n",
                arguments.join(", "),
                r_string(&record.to_string_lossy())
            ),
        )?;
        let executable = crate::r_executable(self.r_home)
            .ok_or_else(|| VerifyError::Runner("the selected R has no executable".into()))?;
        let search = std::env::join_paths(libraries)
            .map_err(|error| VerifyError::Runner(error.to_string()))?;
        let mut command = Command::new(executable);
        command
            .args(["--vanilla", "--no-echo", "-f"])
            .arg(&program)
            .current_dir(&tests)
            .env("R_LIBS", search)
            .env("NOT_CRAN", "true")
            .env_remove("R_HOME")
            .env_remove("R_LIBS_USER")
            .env_remove("R_LIBS_SITE")
            .env_remove("TESTTHAT")
            .env_remove("TESTTHAT_PKG");
        let Some(output) = run_within(&mut command, run.path(), self.time_limit)? else {
            return Ok(None);
        };
        let records = match fs::read_to_string(&record) {
            Ok(text) => decode(&text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        Ok(Some(Execution { output, records }))
    }
}

fn malformed(record: &[String]) -> VerifyError {
    VerifyError::Runner(format!("R wrote an unreadable test record: {record:?}"))
}

fn decode(text: &str) -> Option<Vec<Vec<String>>> {
    let mut lines: Vec<&str> = text.lines().collect();
    (lines.pop()? == "end").then(|| {
        lines
            .into_iter()
            .map(|line| line.split('\t').map(unescape).collect())
            .collect()
    })
}

fn unescape(field: &str) -> String {
    let mut text = String::with_capacity(field.len());
    let mut characters = field.chars();
    while let Some(character) = characters.next() {
        text.push(match character {
            '\\' => match characters.next() {
                Some('t') => '\t',
                Some('r') => '\r',
                Some('n') => '\n',
                Some(other) => other,
                None => '\\',
            },
            other => other,
        });
    }
    text
}

fn normalize(text: &str, root_library: &Path) -> String {
    static ADDRESS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"<([^<>\n]*?)0x[0-9a-fA-F]{6,16}>").expect("valid regex"));
    static TEMPORARY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"Rtmp[A-Za-z0-9]{6}((?:[/\\]+[^/\\\s"'`<>]+)*)"#).expect("valid regex")
    });
    static RANDOM: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[0-9a-f]{8,}").expect("valid regex"));
    static ELAPSED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"Time difference of [0-9.e+-]+ [a-z]+").expect("valid regex"));
    let forward = root_library.to_string_lossy().replace('\\', "/");
    let mut text = text.replace("\r\n", "\n").replace(&forward, "<library>");
    if cfg!(windows) {
        text = text
            .replace(&forward.replace('/', "\\\\"), "<library>")
            .replace(&forward.replace('/', "\\"), "<library>");
    }
    let text = ADDRESS.replace_all(&text, "<${1}address>");
    let text = TEMPORARY.replace_all(&text, |found: &Captures<'_>| {
        format!("<temporary>{}", RANDOM.replace_all(&found[1], "<random>"))
    });
    ELAPSED
        .replace_all(&text, "Time difference of <elapsed>")
        .into_owned()
}

fn r_string(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

fn r_vector(values: impl Iterator<Item = String>) -> String {
    let values: Vec<String> = values.collect();
    if values.is_empty() {
        "character()".into()
    } else {
        format!("c({})", values.join(", "))
    }
}

#[cfg(test)]
#[path = "../../tests/unit/verify/suite.rs"]
mod tests;
