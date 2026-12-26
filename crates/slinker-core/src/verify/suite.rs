use super::VerifyError;
use super::library::RemovedPackage;
use super::process::{Finished, run_within};
use crate::filesystem::copy_followed;
use crate::ir::DroppedImports;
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
    Expressions(usize),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ScriptRun {
    pub script: String,
    #[serde(flatten)]
    pub evidence: Evidence,
    pub stdout: String,
    pub stderr: String,
    pub finished: bool,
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

/// Every script's result from one run of a package's tests.
#[derive(Clone, Debug, Serialize)]
pub struct TestRun {
    pub package: &'static str,
    pub state: State,
    pub scripts: Vec<ScriptRun>,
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
    pub import: Option<String>,
}

impl Exclusion {
    /// A name the Root no longer imports is missing in every state. Any other use works
    /// while the removed package is installed.
    pub(super) fn applies(&self, state: State) -> bool {
        self.import.is_some() || state == State::Absent
    }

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
        match &self.import {
            Some(name) => write!(formatter, " uses `{name}` from `{}`", self.package),
            None => write!(formatter, " uses `{}`", self.package),
        }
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
    records: Vec<Vec<String>>,
    finished: bool,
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

    /// Runs every script. What was run is added to `history` even when a script stops the run.
    pub(super) fn run(
        &self,
        runtime: &Runtime<'_>,
        history: &mut Vec<TestRun>,
    ) -> Result<Vec<ScriptRun>, VerifyError> {
        let mut scripts = Vec::new();
        let result = self.run_scripts(runtime, &mut scripts);
        history.push(TestRun {
            package: runtime.package,
            state: runtime.state,
            scripts: scripts.clone(),
        });
        result.map(|()| scripts)
    }

    fn run_scripts(
        &self,
        runtime: &Runtime<'_>,
        runs: &mut Vec<ScriptRun>,
    ) -> Result<(), VerifyError> {
        for script in self.scripts()? {
            let (run, timed_out) = self.run_script(runtime, script)?;
            let script = run.script.clone();
            runs.push(run);
            if timed_out {
                return Err(VerifyError::TimedOut {
                    package: runtime.package,
                    state: runtime.state,
                    script,
                    limit: self.time_limit,
                });
            }
        }
        Ok(())
    }

    fn run_script(
        &self,
        runtime: &Runtime<'_>,
        script: String,
    ) -> Result<(ScriptRun, bool), VerifyError> {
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
        let clean = |text: &str| normalize(text, runtime.root_library);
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
        for record in &execution.records {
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
        if !execution.finished {
            error = Some(match execution.output.status {
                Some(status) => format!("R stopped before the script finished ({status})"),
                None => format!("stopped after {} seconds", self.time_limit.as_secs()),
            });
        }
        let run = ScriptRun {
            script,
            evidence: if uses_testthat {
                Evidence::Expectations(expectations)
            } else {
                Evidence::Expressions(expressions)
            },
            stdout: clean(&String::from_utf8_lossy(&execution.output.stdout)),
            stderr: clean(&String::from_utf8_lossy(&execution.output.stderr)),
            finished: execution.finished,
            error,
            loaded_package,
        };
        Ok((run, execution.output.status.is_none()))
    }

    /// Finds the tests that use a removed package themselves, with the original installed.
    pub(super) fn uses(
        &self,
        libraries: &[PathBuf],
        removed: &[RemovedPackage],
        dropped: &DroppedImports,
    ) -> Result<Vec<Exclusion>, VerifyError> {
        let names = removed.iter().map(|removed| r_string(&removed.package));
        let execution = self.evaluate(
            USES,
            &[
                r_string(self.package),
                r_vector(
                    libraries
                        .iter()
                        .map(|library| r_string(&library.to_string_lossy())),
                ),
                r_vector(names),
                r_vector(dropped.keys().map(|name| r_string(name))),
                r_vector(dropped.values().map(|import| r_string(&import.package))),
            ],
            libraries,
        )?;
        if execution.output.status.is_none() {
            return Err(VerifyError::Runner(
                "reading the package's tests took too long".into(),
            ));
        }
        if !execution.finished {
            return Err(VerifyError::Runner(format!(
                "could not read the package's tests:\n{}",
                String::from_utf8_lossy(&execution.output.stderr)
            )));
        }
        execution
            .records
            .iter()
            .map(|record| {
                let [scope, path, test, package, import] = record.as_slice() else {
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
                    import: (!import.is_empty()).then(|| import.clone()),
                })
            })
            .collect()
    }

    fn evaluate(
        &self,
        function: &str,
        arguments: &[String],
        libraries: &[PathBuf],
    ) -> Result<Execution, VerifyError> {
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
        let output = run_within(&mut command, run.path(), self.time_limit)?;
        let (records, finished) = match fs::read(&record) {
            Ok(text) => decode(&String::from_utf8_lossy(&text)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (Vec::new(), false),
            Err(error) => return Err(error.into()),
        };
        Ok(Execution {
            output,
            records,
            finished,
        })
    }
}

fn malformed(record: &[String]) -> VerifyError {
    VerifyError::Runner(format!("R wrote an unreadable test record: {record:?}"))
}

/// Reads the complete lines of a record and whether R wrote all of it.
fn decode(text: &str) -> (Vec<Vec<String>>, bool) {
    let written = text.rfind('\n').map_or("", |end| &text[..end]);
    let mut lines: Vec<&str> = written.lines().collect();
    let finished = lines.pop_if(|line| *line == "end").is_some();
    let records = lines
        .into_iter()
        .map(|line| line.split('\t').map(unescape).collect())
        .collect();
    (records, finished)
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
