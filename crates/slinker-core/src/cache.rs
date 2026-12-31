use crate::package::store::ANALYSIS_SCHEMA;
use crate::package::{Digest, PackageName};
use crate::{Error, Result};
use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CacheLocation {
    Default,
    Directory(PathBuf),
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtifactKind {
    Index,
    Binding,
    Environment,
    Parsed,
    Normalization,
    Dispatch,
    BaseBinding,
    Evaluation,
}

impl ArtifactKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Index => "index",
            Self::Binding => "binding",
            Self::Environment => "environment",
            Self::Parsed => "parsed",
            Self::Normalization => "normalization",
            Self::Dispatch => "dispatch",
            Self::BaseBinding => "base-binding",
            Self::Evaluation => "evaluation",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactKey {
    pub kind: ArtifactKind,
    pub package: Option<PackageName>,
    pub digest: Digest,
}

impl ArtifactKey {
    fn columns(&self) -> (&'static str, &str, &str) {
        (
            self.kind.as_str(),
            self.package.as_ref().map_or("", PackageName::as_str),
            self.digest.as_str(),
        )
    }
}

#[derive(Debug)]
pub struct Cache {
    database: Option<Mutex<Connection>>,
}

impl Cache {
    pub(crate) fn enabled(&self) -> bool {
        self.database.is_some()
    }

    pub fn new(location: CacheLocation, schema: &str) -> Result<Self> {
        let (root, explicit) = match location {
            CacheLocation::Disabled => return Ok(Self { database: None }),
            CacheLocation::Directory(root) => (root, true),
            CacheLocation::Default => (default_root(), false),
        };
        let mut directory = root.join("analysis").join(schema);
        if let Err(source) = fs::create_dir_all(&directory) {
            if explicit {
                return Err(Error::Io {
                    path: directory,
                    source,
                });
            }
            directory = std::env::temp_dir()
                .join(format!("slinker-cache-{}", std::process::id()))
                .join("analysis")
                .join(schema);
            fs::create_dir_all(&directory).map_err(|source| Error::Io {
                path: directory.clone(),
                source,
            })?;
        }
        // These artifacts are disposable. A damaged or unavailable database is a cache miss.
        let database = Connection::open(directory.join("cache.sqlite")).and_then(|database| {
            database.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; CREATE TABLE IF NOT EXISTS artifacts (package TEXT NOT NULL, kind TEXT NOT NULL, key TEXT NOT NULL, bytes BLOB NOT NULL, digest TEXT NOT NULL, PRIMARY KEY (package, kind, key)); BEGIN DEFERRED;")?;
            Ok(Mutex::new(database))
        }).ok();
        Ok(Self { database })
    }

    pub fn read<T: DeserializeOwned>(&self, key: &ArtifactKey) -> Option<T> {
        let database = self.database.as_ref()?.lock().ok()?;
        let (bytes, digest): (Vec<u8>, String) = database
            .prepare_cached(
                "SELECT bytes, digest FROM artifacts WHERE kind=?1 AND package=?2 AND key=?3",
            )
            .ok()?
            .query_row(key.columns(), |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()
            .ok()??;
        drop(database);
        let value = (Digest::of(&bytes).as_str() == digest)
            .then(|| serde_json::from_slice(&bytes).ok())
            .flatten();
        if value.is_none() {
            self.remove_unreadable(key, &digest);
        }
        value
    }

    fn remove_unreadable(&self, key: &ArtifactKey, digest: &str) {
        if let Some(Ok(database)) = self.database.as_ref().map(Mutex::lock) {
            let (kind, package, key) = key.columns();
            let _ = database.execute(
                "DELETE FROM artifacts WHERE kind=?1 AND package=?2 AND key=?3 AND digest=?4",
                (kind, package, key, digest),
            );
        }
    }

    pub fn remove_package(&self, package: &PackageName) -> Result<usize> {
        let Some(database) = self.database.as_ref() else {
            return Ok(0);
        };
        let database = database
            .lock()
            .expect("cache database lock is never poisoned");
        let delete = || -> rusqlite::Result<usize> {
            let removed =
                database.execute("DELETE FROM artifacts WHERE package=?1", [package.as_str()])?;
            database.execute_batch("COMMIT; BEGIN DEFERRED;")?;
            Ok(removed)
        };
        delete()
            .map_err(|error| Error::Analysis(format!("failed to remove cached artifacts: {error}")))
    }

    pub fn publish<T: Serialize>(&self, key: &ArtifactKey, value: &T) {
        let Some(database) = self.database.as_ref() else {
            return;
        };
        let Ok(bytes) = serde_json::to_vec(value) else {
            return;
        };
        let digest = Digest::of(&bytes);
        let Ok(database) = database.lock() else {
            return;
        };
        if let Ok(mut statement) = database
            .prepare_cached(match key.kind {
ArtifactKind::Parsed => "INSERT OR REPLACE INTO artifacts(kind,package,key,bytes,digest) VALUES (?1,?2,?3,?4,?5)",
_ => "INSERT OR IGNORE INTO artifacts(kind,package,key,bytes,digest) VALUES (?1,?2,?3,?4,?5)"
})
        {
            let (kind, package, key) = key.columns();
            let _ = statement.execute((kind, package, key, bytes, digest.as_str()));
        }
    }
}

impl Drop for Cache {
    fn drop(&mut self) {
        if let Some(database) = self
            .database
            .as_mut()
            .and_then(|database| database.get_mut().ok())
        {
            let _ = database.execute_batch("COMMIT");
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaDirectory {
    pub schema: String,
    directory: PathBuf,
    pub bytes: u64,
}

#[must_use]
pub fn cache_root(location: &CacheLocation) -> Option<PathBuf> {
    match location {
        CacheLocation::Disabled => None,
        CacheLocation::Directory(root) => Some(root.clone()),
        CacheLocation::Default => Some(default_root()),
    }
}

#[must_use]
pub fn schema_directories(location: &CacheLocation) -> Vec<SchemaDirectory> {
    let Some(root) = cache_root(location) else {
        return Vec::new();
    };
    let Ok(listing) = fs::read_dir(root.join("analysis")) else {
        return Vec::new();
    };
    listing
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .map(|entry| SchemaDirectory {
            schema: entry.file_name().to_string_lossy().into_owned(),
            bytes: fs::read_dir(entry.path())
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|file| file.metadata().ok())
                .map(|metadata| metadata.len())
                .sum(),
            directory: entry.path(),
        })
        .collect()
}

pub fn clear_schemas(location: &CacheLocation) -> Result<u64> {
    remove_schemas(schema_directories(location))
}

pub fn prune_schemas(location: &CacheLocation) -> Result<u64> {
    remove_schemas(
        schema_directories(location)
            .into_iter()
            .filter(|schema| schema.schema != ANALYSIS_SCHEMA),
    )
}

fn remove_schemas(schemas: impl IntoIterator<Item = SchemaDirectory>) -> Result<u64> {
    let mut removed = 0;
    for schema in schemas {
        fs::remove_dir_all(&schema.directory).map_err(|source| Error::Io {
            path: schema.directory,
            source,
        })?;
        removed += schema.bytes;
    }
    Ok(removed)
}

/// Saves the latest verification report of a package and returns its path.
pub fn save_report(
    location: &CacheLocation,
    package: &str,
    report: &[u8],
) -> Result<Option<PathBuf>> {
    let Some(directory) = reports_directory(location) else {
        return Ok(None);
    };
    let path = directory.join(format!("{package}.json"));
    let save = || {
        fs::create_dir_all(&directory)?;
        let one_writer = fs::File::create(directory.with_extension("lock"))?;
        one_writer.lock()?;
        let mut file = tempfile::NamedTempFile::new_in(&directory)?;
        file.write_all(report)?;
        file.persist(&path)?;
        Ok(())
    };
    save().map_err(|source| Error::Io {
        path: path.clone(),
        source,
    })?;
    Ok(Some(path))
}

#[must_use]
pub fn report_bytes(location: &CacheLocation) -> u64 {
    reports_directory(location)
        .and_then(|directory| fs::read_dir(directory).ok())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|file| file.metadata().ok())
        .map(|metadata| metadata.len())
        .sum()
}

pub fn clear_reports(location: &CacheLocation) -> Result<u64> {
    let removed = report_bytes(location);
    if let Some(directory) = reports_directory(location).filter(|directory| directory.exists()) {
        fs::remove_dir_all(&directory).map_err(|source| Error::Io {
            path: directory,
            source,
        })?;
    }
    Ok(removed)
}

pub fn remove_report(location: &CacheLocation, package: &PackageName) -> Result<bool> {
    let Some(path) = reports_directory(location)
        .map(|directory| directory.join(format!("{package}.json")))
        .filter(|path| path.exists())
    else {
        return Ok(false);
    };
    fs::remove_file(&path).map_err(|source| Error::Io { path, source })?;
    Ok(true)
}

fn reports_directory(location: &CacheLocation) -> Option<PathBuf> {
    cache_root(location).map(|root| root.join("verify"))
}

fn default_root() -> PathBuf {
    if cfg!(windows) {
        if let Some(path) = std::env::var_os("LOCALAPPDATA") {
            return PathBuf::from(path).join("slinker").join("cache");
        }
    } else if let Some(path) = std::env::var_os("XDG_CACHE_HOME") {
        return PathBuf::from(path).join("slinker");
    } else if let Some(path) = std::env::var_os("HOME") {
        return PathBuf::from(path).join(".cache").join("slinker");
    }
    std::env::temp_dir().join(format!("slinker-cache-{}", std::process::id()))
}

#[cfg(test)]
#[path = "../tests/unit/cache.rs"]
mod tests;
