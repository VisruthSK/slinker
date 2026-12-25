use crate::package::{BindingName, ExportMap, PackageName};
use oak_semantic::{FunctionHandlers, ImportsResolver, SourceResolution};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub(super) enum ExternalNameOrigin {
    Base,
    Imported {
        package: PackageName,
        name: BindingName,
    },
    Shadowed,
    UnknownImportAll,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NamespaceImportResolution {
    Imported {
        package: PackageName,
        binding: BindingName,
        effect_name: BindingName,
    },
    MissingImportAll {
        package: PackageName,
        binding: BindingName,
    },
    BaseFallback,
}

pub(super) const IMPORT_ALL_EXCLUDED: [&str; 10] = [
    ".__NAMESPACE__.",
    ".__S3MethodsTable__.",
    ".packageName",
    ".First.lib",
    ".Last.lib",
    ".onLoad",
    ".onAttach",
    ".onDetach",
    ".conflicts.OK",
    ".noGenerics",
];

#[derive(Debug, Clone)]
pub(super) enum NamespaceImport {
    From {
        package: PackageName,
        bindings: Vec<(BindingName, BindingName)>,
    },
    All {
        package: PackageName,
        exports: Option<ExportMap>,
        except: BTreeSet<BindingName>,
    },
}

impl NamespaceImport {
    pub(super) fn imports_from_all(except: &BTreeSet<BindingName>, name: &str) -> bool {
        !except.contains(name) && !IMPORT_ALL_EXCLUDED.contains(&name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ImportedBinding {
    pub(crate) package: PackageName,
    pub(crate) binding: BindingName,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ImportRecord {
    pub(crate) package: PackageName,
    pub(crate) names: Vec<(BindingName, BindingName)>,
}

#[derive(Debug, Default, Clone)]
pub(crate) struct NamespaceImports {
    pub(super) imports: Vec<NamespaceImport>,
}

impl NamespaceImports {
    pub(crate) fn add_import_from(
        &mut self,
        package: PackageName,
        bindings: impl IntoIterator<Item = (BindingName, BindingName)>,
    ) {
        self.imports.push(NamespaceImport::From {
            package,
            bindings: bindings.into_iter().collect(),
        });
    }

    pub(crate) fn add_import_all(
        &mut self,
        package: PackageName,
        exports: Option<ExportMap>,
        except: impl IntoIterator<Item = BindingName>,
    ) {
        self.imports.push(NamespaceImport::All {
            package,
            exports,
            except: except.into_iter().collect(),
        });
    }

    pub(crate) fn resolve(&self, name: &str) -> NamespaceImportResolution {
        for import in self.imports.iter().rev() {
            match import {
                NamespaceImport::From { package, bindings } => {
                    if let Some((_, remote)) =
                        bindings.iter().rev().find(|(local, _)| local == name)
                    {
                        return NamespaceImportResolution::Imported {
                            package: package.clone(),
                            binding: remote.clone(),
                            effect_name: remote.clone(),
                        };
                    }
                }
                NamespaceImport::All {
                    package,
                    exports,
                    except,
                } => {
                    if !NamespaceImport::imports_from_all(except, name) {
                        continue;
                    }
                    let Some(exports) = exports else {
                        return NamespaceImportResolution::MissingImportAll {
                            package: package.clone(),
                            binding: BindingName::from(name),
                        };
                    };
                    let Some(binding) = exports.get(name) else {
                        continue;
                    };
                    return NamespaceImportResolution::Imported {
                        package: package.clone(),
                        binding: binding.clone(),
                        effect_name: BindingName::from(name),
                    };
                }
            }
        }

        NamespaceImportResolution::BaseFallback
    }

    pub(crate) fn names(
        &self,
    ) -> std::result::Result<BTreeMap<BindingName, ImportedBinding>, &PackageName> {
        let mut names = BTreeMap::new();
        for import in &self.imports {
            match import {
                NamespaceImport::From { package, bindings } => {
                    for (local, remote) in bindings {
                        names.insert(
                            local.clone(),
                            ImportedBinding {
                                package: package.clone(),
                                binding: remote.clone(),
                            },
                        );
                    }
                }
                NamespaceImport::All {
                    package,
                    exports,
                    except,
                } => {
                    let exports = exports.as_ref().ok_or(package)?;
                    for (name, binding) in exports {
                        if NamespaceImport::imports_from_all(except, name) {
                            names.insert(
                                BindingName::from(name.as_str()),
                                ImportedBinding {
                                    package: package.clone(),
                                    binding: binding.clone(),
                                },
                            );
                        }
                    }
                }
            }
        }
        Ok(names)
    }

    pub(crate) fn records(&self) -> std::result::Result<Vec<ImportRecord>, &PackageName> {
        self.imports
            .iter()
            .map(|import| match import {
                NamespaceImport::From { package, bindings } => Ok(ImportRecord {
                    package: package.clone(),
                    names: bindings.clone(),
                }),
                NamespaceImport::All {
                    package,
                    exports,
                    except,
                } => {
                    let exports = exports.as_ref().ok_or(package)?;
                    Ok(ImportRecord {
                        package: package.clone(),
                        names: exports
                            .keys()
                            .filter(|name| NamespaceImport::imports_from_all(except, name))
                            .map(|name| {
                                (
                                    BindingName::from(name.as_str()),
                                    BindingName::from(name.as_str()),
                                )
                            })
                            .collect(),
                    })
                }
            })
            .collect()
    }
}

#[derive(Debug, Default, Clone)]
pub(crate) struct SharedNames(Arc<BTreeSet<BindingName>>);

impl SharedNames {
    pub(crate) fn contains(&self, name: &str) -> bool {
        self.0.contains(name)
    }
}

impl From<Arc<BTreeSet<BindingName>>> for SharedNames {
    fn from(names: Arc<BTreeSet<BindingName>>) -> Self {
        Self(names)
    }
}

impl From<BTreeSet<BindingName>> for SharedNames {
    fn from(names: BTreeSet<BindingName>) -> Self {
        Self(Arc::new(names))
    }
}

#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Lookups(BTreeMap<String, ExternalNameOrigin>);

impl Lookups {
    pub(crate) fn matches(&self, context: &OakParseContext) -> bool {
        self.0
            .iter()
            .all(|(name, origin)| context.resolve_origin(name) == *origin)
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FrameAccess {
    #[default]
    OwnCode,
    UnknownCode,
}

impl FrameAccess {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::OwnCode => "own",
            Self::UnknownCode => "unknown",
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct OakParseContext {
    frame: FrameAccess,
    lookups: Option<std::cell::RefCell<Lookups>>,
    shadowed_names: SharedNames,
    imports: Arc<NamespaceImports>,
}

impl OakParseContext {
    pub fn new(shadowed_names: BTreeSet<BindingName>) -> Self {
        Self {
            frame: FrameAccess::default(),
            lookups: None,
            shadowed_names: shadowed_names.into(),
            imports: Arc::default(),
        }
    }

    pub(crate) fn with_imports(
        shadowed_names: SharedNames,
        imports: Arc<NamespaceImports>,
    ) -> Self {
        Self {
            frame: FrameAccess::default(),
            lookups: None,
            shadowed_names,
            imports,
        }
    }

    pub(crate) fn with_frame_access(mut self, frame: FrameAccess) -> Self {
        self.frame = frame;
        self
    }

    pub(crate) fn frame_access(&self) -> FrameAccess {
        self.frame
    }

    #[cfg(test)]
    pub(super) fn add_import_from(
        &mut self,
        local: impl Into<BindingName>,
        package: impl Into<PackageName>,
        remote: impl Into<BindingName>,
    ) {
        Arc::make_mut(&mut self.imports)
            .add_import_from(package.into(), [(local.into(), remote.into())]);
    }

    pub(crate) fn recording<T>(mut self, parse: impl FnOnce(&Self) -> T) -> (T, Lookups) {
        self.lookups = Some(Default::default());
        let result = parse(&self);
        let lookups = self
            .lookups
            .expect("recording initialized above")
            .into_inner();
        (result, lookups)
    }

    pub(super) fn origin(&self, name: &str) -> ExternalNameOrigin {
        let origin = self.resolve_origin(name);
        if let Some(log) = &self.lookups {
            log.borrow_mut().0.insert(name.to_owned(), origin.clone());
        }
        origin
    }

    fn resolve_origin(&self, name: &str) -> ExternalNameOrigin {
        if self.shadowed_names.contains(name) {
            return ExternalNameOrigin::Shadowed;
        }
        match self.imports.resolve(name) {
            NamespaceImportResolution::Imported {
                package,
                effect_name,
                ..
            } => ExternalNameOrigin::Imported {
                package,
                name: effect_name,
            },
            NamespaceImportResolution::MissingImportAll { .. } => {
                ExternalNameOrigin::UnknownImportAll
            }
            NamespaceImportResolution::BaseFallback => ExternalNameOrigin::Base,
        }
    }

    pub(super) fn resolves_to_base(&self, name: &str) -> bool {
        matches!(self.origin(name), ExternalNameOrigin::Base)
    }
}

pub(super) struct SlinkerImportsResolver<'a> {
    pub(super) context: &'a OakParseContext,
}

impl ImportsResolver for SlinkerImportsResolver<'_> {
    fn resolve_source(&mut self, _path: &str) -> Option<SourceResolution> {
        None
    }

    fn resolve_effects(&mut self, name: &str, attached: &[String]) -> Option<FunctionHandlers> {
        if !attached.is_empty() {
            return None;
        }

        match self.context.origin(name) {
            ExternalNameOrigin::Base => oak_semantic::effects::lookup("base", name).copied(),
            ExternalNameOrigin::Imported { package, name } => {
                oak_semantic::effects::lookup(&package, &name).copied()
            }
            ExternalNameOrigin::Shadowed | ExternalNameOrigin::UnknownImportAll => None,
        }
    }

    fn resolve_qualified_effects(&mut self, package: &str, name: &str) -> Option<FunctionHandlers> {
        oak_semantic::effects::lookup(package, name).copied()
    }

    fn package_exists(&mut self, _package: &str) -> bool {
        true
    }
}
