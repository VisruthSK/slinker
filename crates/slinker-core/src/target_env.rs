use crate::Error;
use crate::package::BindingName;
use crate::worker::client::WorkerClient;
use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Executable implementing slinker's `__r-worker` protocol.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum WorkerExecutable {
    /// The host dispatches `__r-worker` to `slinker_r_worker::run`.
    #[default]
    CurrentProcess,
    /// A separate slinker executable, for consumers that do not host the worker.
    Standalone(PathBuf),
}

impl WorkerExecutable {
    pub(crate) fn path(&self) -> crate::Result<PathBuf> {
        match self {
            Self::CurrentProcess => std::env::current_exe().map_err(|source| Error::Io {
                path: "<current-executable>".into(),
                source,
            }),
            Self::Standalone(path) => std::path::absolute(path).map_err(|source| Error::Io {
                path: path.clone(),
                source,
            }),
        }
    }
}

/// Lets an R command see the given libraries and none of the user's own settings.
///
/// R falls back to the user's default library and startup files when these variables are
/// unset, so each one is set: `NULL` is R's value for no user library.
pub(crate) fn select_libraries<'a>(
    command: &mut Command,
    r_home: &Path,
    libraries: impl IntoIterator<Item = &'a Path>,
) {
    let absent = |name: &str| r_home.join("etc").join(name);
    let libraries = libraries
        .into_iter()
        .map(|library| library.to_string_lossy())
        .collect::<Vec<_>>()
        .join(if cfg!(windows) { ";" } else { ":" });
    command
        .env("R_LIBS", libraries)
        .env("R_LIBS_USER", "NULL")
        .env("R_ENVIRON_USER", absent("__slinker_no_user_Renviron__"))
        .env("R_PROFILE_USER", absent("__slinker_no_user_Rprofile__"))
        .env_remove("R_LIBS_SITE")
        .env_remove("R_HOME");
}

pub fn r_executable(r_home: &Path) -> Option<PathBuf> {
    [
        r_home.join("bin/x64/R.exe"),
        r_home.join("bin/R.exe"),
        r_home.join("bin/R"),
    ]
    .into_iter()
    .find(|path| path.is_file())
}

#[derive(Clone, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Target {
    pub r_version: String,
    pub os: String,
    pub arch: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TargetEnvironment {
    pub r_home: PathBuf,
    pub target: Target,
    pub libraries: Vec<PathBuf>,
    pub base_bindings: BTreeSet<BindingName>,
    pub base_values: BTreeSet<BindingName>,
    pub folded_by_the_compiler: BTreeSet<BindingName>,
    pub compiler_names: BTreeSet<BindingName>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TargetEnvironmentRequest {
    pub r_home: PathBuf,
    pub libraries: Vec<PathBuf>,
    pub worker_executable: WorkerExecutable,
}

impl TargetEnvironmentRequest {
    pub fn new(r_home: impl Into<PathBuf>) -> Self {
        Self {
            r_home: r_home.into(),
            libraries: Vec::new(),
            worker_executable: WorkerExecutable::default(),
        }
    }

    pub fn capture(self) -> Result<TargetEnvironment, TargetEnvironmentError> {
        self.capture_worker().map(|(target, _)| target)
    }

    pub(crate) fn capture_worker(
        self,
    ) -> Result<(TargetEnvironment, WorkerClient), TargetEnvironmentError> {
        let (target, client) =
            WorkerClient::capture_target(self.r_home, self.libraries, &self.worker_executable)
                .map_err(TargetEnvironmentError)?;
        Ok((target, client))
    }
}

#[derive(Debug)]
pub struct TargetEnvironmentError(Error);

impl fmt::Display for TargetEnvironmentError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "target-environment capture failed: {}", self.0)
    }
}

impl std::error::Error for TargetEnvironmentError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}
