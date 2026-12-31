use crate::{Description, Version};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use tempfile::TempDir;
use thiserror::Error;

#[derive(Debug)]
pub struct SourcePackageSnapshot {
    original_root: PathBuf,
    package: String,
    version: Version,
    description: Description,
    description_source: Arc<str>,
    namespace: Arc<str>,
    root: PathBuf,
    _owner: TempDir,
    fingerprint: crate::package::Digest,
}

const FREEZE_SOURCE: &str = r#"
args <- commandArgs(TRUE)
tools:::.build_packages(
  c("--no-build-vignettes", "--no-manual", "--no-resave-data", args[[1L]]),
  no.q = TRUE
)
archive <- list.files(pattern = "[.]tar[.]gz$")
stopifnot(length(archive) == 1L)
utils::untar(archive, exdir = args[[2L]], tar = "internal")
"#;

pub(super) struct SourcePackage {
    pub(super) root: PathBuf,
    pub(super) name: String,
    version: Version,
    pub(super) description: Description,
    description_source: String,
}

impl SourcePackage {
    pub(super) fn read(path: &Path) -> Result<Self, SourcePackageError> {
        let root =
            dunce::canonicalize(path).map_err(|source| SourcePackageError::Canonicalize {
                path: path.to_path_buf(),
                source,
            })?;
        for required in ["DESCRIPTION", "NAMESPACE", "R"] {
            let candidate = root.join(required);
            let valid = if required == "R" {
                candidate.is_dir()
            } else {
                candidate.is_file()
            };
            if !valid {
                return Err(SourcePackageError::MissingInput(candidate));
            }
        }
        reject_unsupported_entries(&root)?;
        let description_source = fs::read_to_string(root.join("DESCRIPTION"))?;
        let description = Description::parse(&description_source);
        let name = description
            .package()
            .ok_or(SourcePackageError::MissingDescriptionField("Package"))?
            .as_str()
            .to_owned();
        let version = description
            .version_parsed()
            .ok_or(SourcePackageError::MissingDescriptionField("Version"))?
            .map_err(|error| SourcePackageError::InvalidVersion(error.to_string()))?;
        Ok(Self {
            root,
            name,
            version,
            description,
            description_source,
        })
    }

    pub(super) fn freeze(
        self,
        r_home: &Path,
        libraries: &[PathBuf],
    ) -> Result<SourcePackageSnapshot, SourcePackageError> {
        let work = FreezeDirectory::new()?;
        let mut command = work.r_command(r_home, FREEZE_SOURCE)?;
        command.arg(&self.root).arg(work.frozen());
        crate::target_env::select_libraries(
            &mut command,
            r_home,
            libraries.iter().map(PathBuf::as_path),
        );
        command.env("R_DEFAULT_PACKAGES", "").env("LC_COLLATE", "C");
        let output = command.output()?;
        if !output.status.success() {
            return Err(SourcePackageError::failed_build(&output));
        }
        work.snapshot(self)
    }
}

pub(super) struct FreezeDirectory(TempDir);

impl FreezeDirectory {
    pub(super) fn new() -> Result<Self, SourcePackageError> {
        let directory = tempfile::Builder::new()
            .prefix("slinker-source-")
            .tempdir()?;
        fs::create_dir(directory.path().join("source"))?;
        Ok(Self(directory))
    }

    pub(super) fn frozen(&self) -> PathBuf {
        self.0.path().join("source")
    }

    pub(super) fn r_command(
        &self,
        r_home: &Path,
        script: &str,
    ) -> Result<Command, SourcePackageError> {
        let executable = crate::r_executable(r_home).ok_or_else(|| {
            SourcePackageError::Build(format!(
                "selected R has no executable under {}",
                r_home.display()
            ))
        })?;
        let path = self.0.path().join("freeze.R");
        fs::write(&path, script)?;
        let mut command = Command::new(executable);
        command
            .args(["CMD", "R", "--no-restore", "--no-echo", "-f"])
            .arg(path)
            .arg("--args")
            .current_dir(self.0.path())
            .stdin(Stdio::null());
        Ok(command)
    }

    pub(super) fn write_description(
        &self,
        package: &SourcePackage,
    ) -> Result<PathBuf, SourcePackageError> {
        let path = self.0.path().join("DESCRIPTION");
        fs::write(&path, &package.description_source)?;
        Ok(path)
    }

    pub(super) fn snapshot(
        self,
        package: SourcePackage,
    ) -> Result<SourcePackageSnapshot, SourcePackageError> {
        let frozen = self.frozen().join(&package.name);
        // R owns source selection; keep the author's DESCRIPTION rather than build timestamps.
        fs::write(frozen.join("DESCRIPTION"), &package.description_source)?;
        let namespace_path = frozen.join("NAMESPACE");
        let namespace =
            fs::read_to_string(&namespace_path).map_err(|source| SourcePackageError::Read {
                path: namespace_path,
                source,
            })?;
        let fingerprint = crate::package::tree_digest(&frozen)
            .map_err(|error| SourcePackageError::Build(error.to_string()))?;
        Ok(SourcePackageSnapshot {
            original_root: package.root,
            package: package.name,
            version: package.version,
            description: package.description,
            description_source: package.description_source.into(),
            namespace: namespace.into(),
            fingerprint,
            root: frozen,
            _owner: self.0,
        })
    }
}

impl SourcePackageSnapshot {
    pub fn capture(
        path: impl AsRef<Path>,
        r_home: &Path,
        libraries: &[PathBuf],
    ) -> Result<Self, SourcePackageError> {
        SourcePackage::read(path.as_ref())?.freeze(r_home, libraries)
    }

    pub fn original_root(&self) -> &Path {
        &self.original_root
    }

    pub fn package(&self) -> &str {
        &self.package
    }

    pub fn version(&self) -> &Version {
        &self.version
    }

    pub fn description(&self) -> &Description {
        &self.description
    }

    pub fn description_source(&self) -> &str {
        &self.description_source
    }

    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn fingerprint(&self) -> &crate::package::Digest {
        &self.fingerprint
    }
}

#[derive(Debug, Error)]
pub enum SourcePackageError {
    #[error("failed to canonicalize source package path {path}: {source}")]
    Canonicalize {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("source package is missing required input {0}")]
    MissingInput(PathBuf),
    #[error("source package contains {0}, which is neither a regular file nor a directory")]
    UnsupportedEntry(PathBuf),
    #[error("target-R source build failed: {0}")]
    Build(String),
    #[error("source package DESCRIPTION is missing {0}")]
    MissingDescriptionField(&'static str),
    #[error("source package DESCRIPTION has invalid Version: {0}")]
    InvalidVersion(String),
    #[error("failed to read {path}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl SourcePackageError {
    pub(super) fn failed_build(output: &Output) -> Self {
        Self::Build(format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ))
    }
}

fn reject_unsupported_entries(source: &Path) -> Result<(), SourcePackageError> {
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            reject_unsupported_entries(&path)?;
        } else if !file_type.is_file() {
            return Err(SourcePackageError::UnsupportedEntry(path));
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../tests/unit/source/package.rs"]
pub(super) mod tests;
