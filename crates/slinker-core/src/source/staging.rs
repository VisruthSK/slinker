use super::own_code::runs_its_own_code;
use super::package::{FreezeDirectory, SourcePackage, SourcePackageError, SourcePackageSnapshot};
use crate::filesystem::copy_entry;
use crate::target_env::{r_executable, select_libraries};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;
use thiserror::Error;

#[derive(Debug)]
pub struct StagedRoot {
    source_root: PathBuf,
    library: PathBuf,
    package_root: PathBuf,
    _owner: TempDir,
}

impl StagedRoot {
    pub(crate) fn source_root(&self) -> &Path {
        &self.source_root
    }

    pub fn library(&self) -> &Path {
        &self.library
    }

    pub fn package_root(&self) -> &Path {
        &self.package_root
    }
}

const FREEZE_AND_INSTALL: &str = include_str!("freeze_and_install.R");

pub fn freeze_and_stage(
    path: &Path,
    r_home: &Path,
    libraries: &[PathBuf],
) -> Result<(SourcePackageSnapshot, StagedRoot), StagingError> {
    let package = SourcePackage::read(path)?;
    if runs_its_own_code(&package)? {
        let snapshot = package.freeze(r_home, libraries)?;
        let staged = stage_root(&snapshot, r_home, libraries)?;
        return Ok((snapshot, staged));
    }
    let work = FreezeDirectory::new()?;
    let staging = StagingDirectory::new()?;
    let mut command = work.r_command(r_home, FREEZE_AND_INSTALL)?;
    command
        .arg(&package.root)
        .arg(work.frozen())
        .arg(work.write_description(&package)?)
        .arg(staging.sources())
        .arg(&staging.library);
    select_libraries(
        &mut command,
        r_home,
        std::iter::once(staging.library.as_path()).chain(libraries.iter().map(PathBuf::as_path)),
    );
    command
        .env("R_DEFAULT_PACKAGES", "NULL")
        .env("LC_COLLATE", "C");
    let output = command.output()?;
    if !output.status.success() {
        return Err(if staging.sources().exists() {
            StagingError::failed_install(&output)
        } else {
            SourcePackageError::failed_build(&output).into()
        });
    }
    let source_root = staging.sources().join(&package.name);
    let snapshot = work.snapshot(package)?;
    let staged = staging.staged(source_root, &snapshot)?;
    Ok((snapshot, staged))
}

struct StagingDirectory {
    library: PathBuf,
    owner: TempDir,
}

impl StagingDirectory {
    fn new() -> std::io::Result<Self> {
        let owner = tempfile::Builder::new()
            .prefix("slinker-stage-")
            .tempdir()?;
        let library = owner.path().join("library");
        std::fs::create_dir(&library)?;
        Ok(Self { library, owner })
    }

    fn sources(&self) -> PathBuf {
        self.owner.path().join("source")
    }

    fn staged(
        self,
        source_root: PathBuf,
        snapshot: &SourcePackageSnapshot,
    ) -> Result<StagedRoot, StagingError> {
        let package_root = self.library.join(snapshot.package());
        if !package_root.join("DESCRIPTION").is_file() {
            return Err(StagingError::MissingInstalledRoot(package_root));
        }
        Ok(StagedRoot {
            source_root,
            library: self.library,
            package_root,
            _owner: self.owner,
        })
    }
}

pub fn stage_root(
    snapshot: &SourcePackageSnapshot,
    r_home: &Path,
    libraries: &[PathBuf],
) -> Result<StagedRoot, StagingError> {
    let staging = StagingDirectory::new()?;
    let source_root = staging.sources().join(snapshot.package());
    copy_entry(snapshot.root(), &source_root)?;
    install_source(r_home, &source_root, &staging.library, libraries)?;
    staging.staged(source_root, snapshot)
}

pub(crate) fn install_source(
    r_home: &Path,
    source: &Path,
    library: &Path,
    libraries: &[PathBuf],
) -> Result<(), StagingError> {
    let executable = r_executable(r_home).ok_or_else(|| StagingError::MissingR(r_home.into()))?;
    let mut command = Command::new(executable);
    command
        .args(["CMD", "INSTALL", "--no-test-load"])
        .arg(format!("--library={}", library.display()))
        .arg(source)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    select_libraries(
        &mut command,
        r_home,
        std::iter::once(library).chain(libraries.iter().map(PathBuf::as_path)),
    );
    let output = command.output()?;
    if !output.status.success() {
        return Err(StagingError::failed_install(&output));
    }
    Ok(())
}

#[derive(Debug, Error)]
pub enum StagingError {
    #[error(transparent)]
    Source(#[from] SourcePackageError),
    #[error("selected R installation has no executable under {0}")]
    MissingR(PathBuf),
    #[error("target-R staging install failed ({status})\nstdout:\n{stdout}\nstderr:\n{stderr}")]
    Install {
        status: String,
        stdout: String,
        stderr: String,
    },
    #[error("target-R staging did not create installed root at {0}")]
    MissingInstalledRoot(PathBuf),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl StagingError {
    fn failed_install(output: &Output) -> Self {
        Self::Install {
            status: output.status.to_string(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    }
}

#[cfg(test)]
#[path = "../../tests/unit/source/staging.rs"]
mod tests;
