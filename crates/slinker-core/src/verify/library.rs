use super::VerifyError;
use crate::filesystem::copy_followed;
use crate::metadata::{RelationField, relations};
use crate::package::PackageName;
use crate::session::SessionOptions;
use crate::{Description, Version};
use r_metadata::Priority;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

const REQUIRED: [RelationField; 3] = [
    RelationField::Depends,
    RelationField::Imports,
    RelationField::LinkingTo,
];

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct RemovedPackage {
    pub package: PackageName,
    #[serde(serialize_with = "version_text")]
    pub version: Version,
}

fn version_text<S: serde::Serializer>(version: &Version, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(version)
}

struct Installed {
    version: Version,
    requires: Vec<PackageName>,
}

pub(super) struct StagedLibrary {
    directory: PathBuf,
    packages: BTreeMap<PackageName, Installed>,
    linked: Vec<PackageName>,
}

pub(super) struct SplitLibrary {
    pub(super) removed: PathBuf,
    pub(super) kept: PathBuf,
    pub(super) packages: Vec<RemovedPackage>,
}

impl StagedLibrary {
    pub(super) fn copy(
        root: &Description,
        libraries: &[PathBuf],
        r_home: &Path,
        directory: PathBuf,
        options: &SessionOptions,
    ) -> Result<Self, VerifyError> {
        fs::create_dir(&directory)?;
        let base = dunce::canonicalize(r_home.join("library"))?;
        let mut pending = required(root)?;
        pending.extend(named(root, RelationField::Suggests)?);
        pending.extend(options.external.iter().chain(&options.linked).cloned());
        let mut packages = BTreeMap::new();
        while let Some(name) = pending.pop() {
            if packages.contains_key(&name) {
                continue;
            }
            let Some(library) = libraries
                .iter()
                .find(|library| library.join(name.as_str()).join("DESCRIPTION").is_file())
            else {
                continue;
            };
            let source = library.join(name.as_str());
            let description = Description::parse(&fs::read_to_string(source.join("DESCRIPTION"))?);
            if matches!(description.priority_parsed(), Some(Ok(Priority::Base))) {
                continue;
            }
            let version = description
                .version_parsed()
                .and_then(Result::ok)
                .ok_or_else(|| {
                    VerifyError::Library(format!("{} has no valid Version", source.display()))
                })?;
            let requires = required(&description)?;
            pending.extend(requires.iter().cloned());
            if dunce::canonicalize(library)? != base {
                copy_followed(&source, &directory.join(name.as_str()))?;
            }
            packages.insert(name, Installed { version, requires });
        }
        Ok(Self {
            directory,
            packages,
            linked: options.linked.clone(),
        })
    }

    pub(super) fn directory(&self) -> &Path {
        &self.directory
    }

    fn closure(&self, mut pending: Vec<PackageName>) -> BTreeSet<PackageName> {
        let mut found = BTreeSet::new();
        while let Some(name) = pending.pop() {
            if let Some(installed) = self.packages.get(&name)
                && found.insert(name)
            {
                pending.extend(installed.requires.iter().cloned());
            }
        }
        found
    }

    pub(super) fn split(
        self,
        original: &Description,
        generated: &Description,
        removed: PathBuf,
        kept: PathBuf,
    ) -> Result<SplitLibrary, VerifyError> {
        let needed = self.closure(required(generated)?);
        let mut roots = required(original)?;
        roots.extend(self.linked.iter().cloned());
        let gone: BTreeSet<PackageName> = self
            .closure(roots)
            .into_iter()
            .filter(|name| !needed.contains(name))
            .collect();
        if gone.is_empty() {
            return Err(VerifyError::NothingRemoved);
        }
        let mut unusable = gone.clone();
        loop {
            let more: Vec<_> = self
                .packages
                .iter()
                .filter(|(name, installed)| {
                    !unusable.contains(*name)
                        && installed
                            .requires
                            .iter()
                            .any(|name| unusable.contains(name))
                })
                .map(|(name, _)| name.clone())
                .collect();
            if more.is_empty() {
                break;
            }
            unusable.extend(more);
        }
        if unusable.iter().any(|name| name.as_str() == "testthat") {
            return Err(VerifyError::RunnerNeedsRemoved(
                gone.iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", "),
            ));
        }
        fs::create_dir(&removed)?;
        fs::create_dir(&kept)?;
        for name in self.packages.keys() {
            let source = self.directory.join(name.as_str());
            if source.is_dir() {
                let library = if unusable.contains(name) {
                    &removed
                } else {
                    &kept
                };
                fs::rename(source, library.join(name.as_str()))?;
            }
        }
        fs::remove_dir(&self.directory)?;
        let packages = gone
            .into_iter()
            .map(|package| RemovedPackage {
                version: self.packages[&package].version.clone(),
                package,
            })
            .collect();
        Ok(SplitLibrary {
            removed,
            kept,
            packages,
        })
    }
}

fn named(description: &Description, field: RelationField) -> Result<Vec<PackageName>, VerifyError> {
    Ok(relations(description, field)
        .map_err(VerifyError::Library)?
        .iter()
        .map(|relation| PackageName::from(relation.package()))
        .filter(|name| name.as_str() != "R")
        .collect())
}

fn required(description: &Description) -> Result<Vec<PackageName>, VerifyError> {
    let mut packages = Vec::new();
    for field in REQUIRED {
        packages.extend(named(description, field)?);
    }
    Ok(packages)
}
