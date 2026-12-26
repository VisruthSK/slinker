mod compare;
mod library;
mod process;
mod suite;

pub use compare::Difference;
pub use library::RemovedPackage;
pub use suite::{Evidence, Exclusion, Expectation, Scope, ScriptRun, State, TestRun};

use crate::build::BuildReport;
use crate::ir::DroppedImports;
use crate::package::{Digest, tree_digest};
use crate::session::{SessionError, SessionOptions, SourceSession};
use crate::source::{SourcePackageError, SourcePackageSnapshot, StagingError, install_source};
use crate::{Description, Target, TargetEnvironment, TargetEnvironmentRequest};
use compare::{first_difference, require_evidence, require_passing};
use library::StagedLibrary;
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use suite::{Runtime, Suite};
use tempfile::TempDir;

/// How long one test script may run unless the caller chooses otherwise.
pub const DEFAULT_TIME_LIMIT: Duration = Duration::from_mins(30);

#[derive(Debug, thiserror::Error)]
pub enum VerifyError {
    #[error(transparent)]
    Session(#[from] SessionError),
    #[error("could not install the {package} package")]
    Install {
        package: &'static str,
        source: StagingError,
    },
    #[error("no tests ran: {0}")]
    NoTests(String),
    #[error("the original package fails its own tests with its dependencies {state}: {failure}")]
    OriginalFails { state: State, failure: String },
    #[error(
        "the original package's tests give different results each time with its dependencies {state}, first at {place}"
    )]
    Unstable { state: State, place: String },
    #[error("the build removed no dependencies, so there is nothing to verify")]
    NothingRemoved,
    #[error("testthat needs {0}, so the tests cannot run without it")]
    RunnerNeedsRemoved(String),
    #[error("the tests with dependencies {state} prove nothing: {message}")]
    InvalidRun { state: State, message: String },
    #[error(
        "`{script}` was stopped after {} seconds on the {package} package with dependencies {state}",
        limit.as_secs()
    )]
    TimedOut {
        package: &'static str,
        state: State,
        script: String,
        limit: Duration,
    },
    #[error("could not read the package library: {0}")]
    Library(String),
    #[error("could not run the tests: {0}")]
    Runner(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl From<SourcePackageError> for VerifyError {
    fn from(error: SourcePackageError) -> Self {
        SessionError::from(error).into()
    }
}

impl VerifyError {
    pub fn blockers(&self) -> Option<&BuildReport> {
        match self {
            Self::Session(SessionError::Preflight(crate::build::PreflightError::Blocked(
                report,
            ))) => Some(report),
            _ => None,
        }
    }
}

/// Why a verification reached no verdict, with every test result it had by then.
#[derive(Debug)]
pub struct Stopped {
    pub error: VerifyError,
    pub record: Option<Box<StoppedReport>>,
}

impl std::fmt::Display for Stopped {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(formatter)
    }
}

impl std::error::Error for Stopped {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.error.source()
    }
}

impl<E: Into<VerifyError>> From<E> for Stopped {
    fn from(error: E) -> Self {
        Self {
            error: error.into(),
            record: None,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct StateReport {
    pub state: State,
    pub compared: usize,
    pub skipped: usize,
    pub excluded: Vec<Exclusion>,
    pub difference: Option<Difference>,
    pub original: Vec<ScriptRun>,
    pub generated: Vec<ScriptRun>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Same,
    Different,
}

#[derive(Clone, Debug, Serialize)]
struct Subject {
    package: String,
    version: String,
    slinker: &'static str,
    target: Target,
    source: Digest,
    generated: Digest,
    removed: Vec<RemovedPackage>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    status: Verdict,
    #[serde(flatten)]
    subject: Subject,
    states: Vec<StateReport>,
}

#[derive(Clone, Debug, Serialize)]
pub struct StoppedReport {
    #[serde(flatten)]
    subject: Subject,
    runs: Vec<TestRun>,
}

impl StoppedReport {
    pub fn package(&self) -> &str {
        &self.subject.package
    }
}

impl Report {
    pub fn verdict(&self) -> Verdict {
        self.status
    }

    pub fn package(&self) -> &str {
        &self.subject.package
    }

    pub fn version(&self) -> &str {
        &self.subject.version
    }

    pub fn removed(&self) -> &[RemovedPackage] {
        &self.subject.removed
    }

    pub fn states(&self) -> &[StateReport] {
        &self.states
    }
}

struct Staged {
    root: PathBuf,
    snapshot: SourcePackageSnapshot,
    target: TargetEnvironment,
    _work: TempDir,
}

impl Staged {
    fn new(
        path: &Path,
        options: &SessionOptions,
        r_home: PathBuf,
    ) -> Result<(Self, StagedLibrary), VerifyError> {
        let mut request = TargetEnvironmentRequest::new(r_home);
        for library in &options.libraries {
            request.libraries.push(std::path::absolute(library)?);
        }
        request.worker_executable = options.worker_executable.clone();
        let target = request.capture().map_err(SessionError::from)?;
        let snapshot = SourcePackageSnapshot::capture(path, &target.r_home, &target.libraries)?;
        let work = tempfile::Builder::new()
            .prefix("slinker-verify-")
            .tempdir()?;
        let root = dunce::canonicalize(work.path())?;
        let library = StagedLibrary::copy(
            snapshot.description(),
            &target.libraries,
            &target.r_home,
            root.join("build"),
            options,
        )?;
        let staged = Self {
            root,
            snapshot,
            target,
            _work: work,
        };
        staged.suite(DEFAULT_TIME_LIMIT).scripts()?;
        Ok((staged, library))
    }

    fn install_original(&self, library: &Path, libraries: &[PathBuf]) -> Result<(), VerifyError> {
        let source = self.root.join("source");
        crate::filesystem::copy_entry(self.snapshot.root(), &source)?;
        install(&self.target.r_home, "original", &source, library, libraries)
    }

    fn suite(&self, time_limit: Duration) -> Suite<'_> {
        Suite {
            time_limit,
            r_home: &self.target.r_home,
            package: self.snapshot.package(),
            tests: self.snapshot.root().join("tests"),
            work: &self.root,
        }
    }
}

fn install(
    r_home: &Path,
    package: &'static str,
    source: &Path,
    library: &Path,
    libraries: &[PathBuf],
) -> Result<(), VerifyError> {
    fs::create_dir(library)?;
    install_source(r_home, source, library, libraries)
        .map_err(|source| VerifyError::Install { package, source })
}

/// Runs the original package's own tests and fails unless they pass.
pub fn check_original(
    path: &Path,
    options: &SessionOptions,
    r_home: PathBuf,
    time_limit: Duration,
) -> Result<(), VerifyError> {
    let (staged, dependencies) = Staged::new(path, options, r_home)?;
    let library = staged.root.join("original");
    let dependencies = dependencies.directory().to_path_buf();
    staged.install_original(&library, std::slice::from_ref(&dependencies))?;
    let state = State::Installed;
    let runs = staged.suite(time_limit).run(
        &Runtime {
            package: "original",
            root_library: &library,
            libraries: vec![library.clone(), dependencies],
            removed: &[],
            state,
        },
        &mut Vec::new(),
    )?;
    require_passing(state, &runs)?;
    require_evidence(state, &runs, &[])?;
    Ok(())
}

/// Builds the package, then compares its own tests on the original and the generated package
/// with the removed dependencies absent, installed and already loaded.
pub fn verify(
    path: &Path,
    options: &SessionOptions,
    r_home: PathBuf,
    time_limit: Duration,
) -> Result<Report, Stopped> {
    let (staged, dependencies) = Staged::new(path, options, r_home)?;
    let r_home = &staged.target.r_home;
    let artifact = staged.root.join("artifact");
    let build = SessionOptions {
        libraries: vec![dependencies.directory().to_path_buf()],
        ..options.clone()
    };
    let dropped =
        SourceSession::prepare(staged.snapshot.root(), &build, r_home.clone())?.build(&artifact)?;
    let digest = tree_digest(&artifact).map_err(SessionError::from)?;
    let description = Description::parse(&fs::read_to_string(artifact.join("DESCRIPTION"))?);
    let split = dependencies.split(
        staged.snapshot.description(),
        &description,
        staged.root.join("removed"),
        staged.root.join("kept"),
    )?;

    let original = staged.root.join("original");
    let generated = staged.root.join("generated");
    let present = [split.removed.clone(), split.kept.clone()];
    staged.install_original(&original, &present)?;
    install(
        r_home,
        "generated",
        &artifact,
        &generated,
        std::slice::from_ref(&split.kept),
    )?;

    let installed = Installed {
        suite: staged.suite(time_limit),
        original,
        generated,
        present,
        removed: &split.packages,
        dropped,
    };
    let mut runs = Vec::new();
    let compared = installed.compare(&mut runs);
    let subject = Subject {
        package: staged.snapshot.package().to_owned(),
        version: staged.snapshot.version().to_string(),
        slinker: env!("CARGO_PKG_VERSION"),
        target: staged.target.target.clone(),
        source: staged.snapshot.fingerprint().clone(),
        generated: digest,
        removed: split.packages.clone(),
    };
    match compared {
        Ok(states) => Ok(Report {
            status: if states.iter().all(|state| state.difference.is_none()) {
                Verdict::Same
            } else {
                Verdict::Different
            },
            subject,
            states,
        }),
        Err(error) => Err(Stopped {
            error,
            record: Some(Box::new(StoppedReport { subject, runs })),
        }),
    }
}

struct Installed<'a> {
    suite: Suite<'a>,
    original: PathBuf,
    generated: PathBuf,
    present: [PathBuf; 2],
    removed: &'a [RemovedPackage],
    dropped: DroppedImports,
}

impl Installed<'_> {
    fn compare(&self, history: &mut Vec<TestRun>) -> Result<Vec<StateReport>, VerifyError> {
        let unloaded = self.passing_original(State::Installed, history)?;
        let uses = self.suite.uses(
            &searched(&self.original, &self.present),
            self.removed,
            &self.dropped,
        )?;
        let mut states = Vec::new();
        for state in State::ALL {
            let (oracle_state, dependencies) = match state {
                State::Absent => (State::Installed, &self.present[1..]),
                State::Installed | State::Loaded => (state, &self.present[..]),
            };
            let original_runs = match oracle_state {
                State::Loaded => self.passing_original(oracle_state, history)?,
                State::Absent | State::Installed => unloaded.clone(),
            };
            let excluded: Vec<Exclusion> = uses
                .iter()
                .filter(|exclusion| exclusion.applies(state))
                .cloned()
                .collect();
            let counts = require_evidence(state, &original_runs, &excluded)?;
            let generated_runs =
                self.run("generated", &self.generated, state, dependencies, history)?;
            let difference = first_difference(&original_runs, &generated_runs, &excluded);
            if difference.is_some() {
                let again = self.run(
                    "original",
                    &self.original,
                    oracle_state,
                    &self.present,
                    history,
                )?;
                if let Some(unstable) = first_difference(&original_runs, &again, &excluded) {
                    return Err(VerifyError::Unstable {
                        state: oracle_state,
                        place: unstable.place(),
                    });
                }
            }
            states.push(StateReport {
                state,
                compared: counts.compared,
                skipped: counts.skipped,
                excluded,
                difference,
                original: original_runs,
                generated: generated_runs,
            });
        }
        Ok(states)
    }

    fn passing_original(
        &self,
        state: State,
        history: &mut Vec<TestRun>,
    ) -> Result<Vec<ScriptRun>, VerifyError> {
        let runs = self.run("original", &self.original, state, &self.present, history)?;
        require_passing(state, &runs)?;
        Ok(runs)
    }

    fn run(
        &self,
        package: &'static str,
        library: &Path,
        state: State,
        dependencies: &[PathBuf],
        history: &mut Vec<TestRun>,
    ) -> Result<Vec<ScriptRun>, VerifyError> {
        self.suite.run(
            &Runtime {
                package,
                root_library: library,
                libraries: searched(library, dependencies),
                removed: self.removed,
                state,
            },
            history,
        )
    }
}

fn searched(library: &Path, dependencies: &[PathBuf]) -> Vec<PathBuf> {
    std::iter::once(library.to_path_buf())
        .chain(dependencies.iter().cloned())
        .collect()
}
