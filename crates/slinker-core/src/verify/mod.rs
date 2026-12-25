mod compare;
mod library;
mod process;
mod suite;

pub use compare::Difference;
pub use library::RemovedPackage;
pub use suite::{Evidence, Exclusion, Expectation, Scope, ScriptRun, State};

use crate::build::BuildReport;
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
pub struct Report {
    status: Verdict,
    package: String,
    version: String,
    slinker: &'static str,
    target: Target,
    source: Digest,
    generated: Digest,
    removed: Vec<RemovedPackage>,
    states: Vec<StateReport>,
}

impl Report {
    pub fn verdict(&self) -> Verdict {
        self.status
    }

    pub fn package(&self) -> &str {
        &self.package
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn removed(&self) -> &[RemovedPackage] {
        &self.removed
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
    let runs = staged.suite(time_limit).run(&Runtime {
        package: "original",
        root_library: &library,
        libraries: vec![library.clone(), dependencies],
        removed: &[],
        state,
    })?;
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
) -> Result<Report, VerifyError> {
    let (staged, dependencies) = Staged::new(path, options, r_home)?;
    let r_home = &staged.target.r_home;
    let artifact = staged.root.join("artifact");
    let build = SessionOptions {
        libraries: vec![dependencies.directory().to_path_buf()],
        ..options.clone()
    };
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

    let suite = staged.suite(time_limit);
    let run = |package, library: &PathBuf, state, dependencies: &[PathBuf]| {
        suite.run(&Runtime {
            package,
            root_library: library,
            libraries: std::iter::once(library)
                .chain(dependencies)
                .cloned()
                .collect(),
            removed: &split.packages,
            state,
        })
    };
    let baseline = |state| {
        let runs = run("original", &original, state, &present)?;
        require_passing(state, &runs)?;
        Ok::<_, VerifyError>(runs)
    };
    let unloaded = baseline(State::Installed)?;
    let uses = suite.uses(&split.packages)?;
    let mut states = Vec::new();
    for state in State::ALL {
        let (oracle_state, dependencies) = match state {
            State::Absent => (State::Installed, &present[1..]),
            State::Installed | State::Loaded => (state, &present[..]),
        };
        let original_runs = match oracle_state {
            State::Loaded => baseline(oracle_state)?,
            State::Absent | State::Installed => unloaded.clone(),
        };
        let excluded = match state {
            State::Absent => uses.clone(),
            State::Installed | State::Loaded => Vec::new(),
        };
        let counts = require_evidence(state, &original_runs, &excluded)?;
        let generated_runs = run("generated", &generated, state, dependencies)?;
        let difference = first_difference(&original_runs, &generated_runs, &excluded);
        if difference.is_some() {
            let again = run("original", &original, oracle_state, &present)?;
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
    let status = if states.iter().all(|state| state.difference.is_none()) {
        Verdict::Same
    } else {
        Verdict::Different
    };
    Ok(Report {
        status,
        package: staged.snapshot.package().to_owned(),
        version: staged.snapshot.version().to_string(),
        slinker: env!("CARGO_PKG_VERSION"),
        target: staged.target.target.clone(),
        source: staged.snapshot.fingerprint().clone(),
        generated: digest,
        removed: split.packages,
        states,
    })
}
