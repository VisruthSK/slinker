use crate::Description;
use crate::package::{
    BindingName, ClassName, ComponentName, DataSetId, DatasetName, ExportName, GenericName,
    PackageIdentity, PackageName, ResourcePath, SymbolName,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};

pub type ExportMap = BTreeMap<ExportName, BindingName>;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ImportBinding {
    pub local: BindingName,
    pub remote: BindingName,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum ImportSpec {
    All {
        package: PackageName,
        except: Vec<BindingName>,
    },
    From {
        package: PackageName,
        bindings: Vec<ImportBinding>,
    },
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct S3Registration {
    pub generic: GenericSpec,
    pub class: ClassName,
    pub method: BindingName,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct GenericSpec {
    pub package: Option<PackageName>,
    pub name: GenericName,
}

impl std::fmt::Display for GenericSpec {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(package) = &self.package {
            write!(formatter, "{package}::{}", self.name)
        } else {
            formatter.write_str(&self.name)
        }
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct NativeFacts {
    #[serde(default)]
    pub callbacks: Vec<BindingName>,
    #[serde(default)]
    pub returned_classes: Option<Vec<ClassName>>,
    #[serde(default)]
    pub session_effects: Vec<SymbolName>,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum NativeObstacle {
    UnauditedR {
        version: String,
    },
    Unreadable {
        library: String,
        reason: String,
    },
    UnknownLibrary {
        library: String,
        dependency: String,
    },
    RuntimeLookup {
        library: String,
        symbol: SymbolName,
    },
    PackageLookup {
        library: String,
        text: String,
    },
    UnknownOrdinal {
        library: String,
        provider: String,
        ordinal: u16,
    },
}

impl std::fmt::Display for NativeObstacle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnauditedR { version } => write!(
                formatter,
                "slinker has no list of the functions in R {version} that never run R code"
            ),
            Self::Unreadable { library, reason } => {
                write!(formatter, "`{library}` cannot be read: {reason}")
            }
            Self::UnknownLibrary {
                library,
                dependency,
            } => write!(
                formatter,
                "`{library}` loads `{dependency}`, which slinker cannot find"
            ),
            Self::RuntimeLookup { library, symbol } => write!(
                formatter,
                "`{library}` can look up functions while running with `{symbol}`"
            ),
            Self::PackageLookup { library, text } => write!(
                formatter,
                "`{library}` can run R code and contains `{text}`, which can find a package by name"
            ),
            Self::UnknownOrdinal {
                library,
                provider,
                ordinal,
            } => write!(
                formatter,
                "`{library}` imports function number {ordinal} of `{provider}` without its name"
            ),
        }
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct NativeRoutineSummary {
    pub selector: SymbolName,
    #[serde(default)]
    pub callback_arguments: Vec<usize>,
    #[serde(default)]
    pub returned_classes: Option<Vec<ClassName>>,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum NativeSafety {
    Unproven(Vec<NativeObstacle>),
    Safe(NativeFacts),
    Summarized(Vec<NativeRoutineSummary>),
    Unsupported(Vec<String>),
}

impl NativeFacts {
    pub fn may_run_r(&self) -> bool {
        !self.callbacks.is_empty() || self.returned_classes.is_none()
    }
}

impl NativeRoutineSummary {
    pub fn may_run_r(&self) -> bool {
        !self.callback_arguments.is_empty() || self.returned_classes.is_none()
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct NativeRegistration {
    pub prefix: String,
    pub suffix: String,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct NativeSymbolBinding {
    pub binding: BindingName,
    pub symbol: SymbolName,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct NativeComponent {
    pub name: ComponentName,
    pub alias: String,
    pub registration: Option<NativeRegistration>,
    pub symbols: Vec<NativeSymbolBinding>,
    pub library: NativeLibrary,
    pub safety: NativeSafety,
    pub fixed_results: BTreeMap<SymbolName, FixedObject>,
    pub names_in_code: BTreeSet<BindingName>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum FixedObject {
    MissingArgument,
    Null,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum NativeLibrary {
    Missing,
    Unloadable {
        library: ResourcePath,
        error: String,
    },
    Loaded {
        library: ResourcePath,
        routines: NativeRoutines,
        name_lookup: NameLookup,
    },
}

impl NativeLibrary {
    pub fn path(&self) -> Option<&ResourcePath> {
        match self {
            Self::Missing => None,
            Self::Unloadable { library, .. } | Self::Loaded { library, .. } => Some(library),
        }
    }

    pub fn routines(&self) -> Option<&NativeRoutines> {
        match self {
            Self::Loaded { routines, .. } => Some(routines),
            Self::Missing | Self::Unloadable { .. } => None,
        }
    }

    pub fn name_lookup(&self) -> Option<NameLookup> {
        match self {
            Self::Loaded { name_lookup, .. } => Some(*name_lookup),
            Self::Missing | Self::Unloadable { .. } => None,
        }
    }
}

#[derive(Clone, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct NativeRoutines {
    pub c: Vec<NativeRoutine>,
    pub call: Vec<NativeRoutine>,
    pub fortran: Vec<NativeRoutine>,
    pub external: Vec<NativeRoutine>,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct NativeRoutine {
    pub name: SymbolName,
    /// None denotes R's variable-arity registration (-1).
    pub parameters: Option<u32>,
}

impl NativeRoutines {
    pub fn of(&self, interface: NativeInterface) -> &[NativeRoutine] {
        match interface {
            NativeInterface::C => &self.c,
            NativeInterface::Call => &self.call,
            NativeInterface::Fortran => &self.fortran,
            NativeInterface::External => &self.external,
        }
    }

    pub fn names(&self) -> BTreeSet<&str> {
        [&self.c, &self.call, &self.fortran, &self.external]
            .into_iter()
            .flatten()
            .map(|routine| routine.name.as_str())
            .collect()
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum NativeInterface {
    C,
    Call,
    Fortran,
    External,
}

impl NativeInterface {
    pub fn of_callee(callee: &str) -> Option<Self> {
        match callee {
            ".C" => Some(Self::C),
            ".Call" => Some(Self::Call),
            ".Fortran" => Some(Self::Fortran),
            ".External" | ".External2" => Some(Self::External),
            _ => None,
        }
    }

    pub fn registration_table(self) -> &'static str {
        match self {
            Self::C => ".C",
            Self::Call => ".Call",
            Self::Fortran => ".Fortran",
            Self::External => ".External",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum NameLookup {
    Forced,
    Allowed,
}

impl NativeComponent {
    pub fn bindings(&self) -> impl Iterator<Item = NativeSymbolBinding> + '_ {
        let registered = self.registration.iter().flat_map(|fixes| {
            self.library
                .routines()
                .into_iter()
                .flat_map(NativeRoutines::names)
                .map(move |routine| NativeSymbolBinding {
                    binding: format!("{}{routine}{}", fixes.prefix, fixes.suffix).into(),
                    symbol: routine.into(),
                })
        });
        self.symbols.iter().cloned().chain(registered)
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct LifecycleMetadata {
    pub on_load: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataStorage {
    #[default]
    Embedded,
    FileBacked,
}

impl From<bool> for DataStorage {
    fn from(file_backed: bool) -> Self {
        if file_backed {
            Self::FileBacked
        } else {
            Self::Embedded
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PackageData {
    sets: BTreeMap<DataSetId, Vec<DatasetName>>,
    storage: DataStorage,
}

impl PackageData {
    pub fn new(sets: BTreeMap<DataSetId, Vec<DatasetName>>, storage: DataStorage) -> Self {
        Self { sets, storage }
    }

    pub fn set(&self, name: &str) -> Option<&[DatasetName]> {
        self.sets.get(name).map(Vec::as_slice)
    }

    pub fn defines(&self, object: &str) -> bool {
        self.sets
            .values()
            .any(|objects| objects.iter().any(|candidate| candidate == object))
    }

    pub fn storage(&self) -> DataStorage {
        self.storage
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct S4Directives {
    pub exports: bool,
    pub class_imports: Vec<ImportSpec>,
    pub method_imports: Vec<ImportSpec>,
}

#[derive(Clone, Debug)]
pub struct PackageIndex {
    pub s4: S4Directives,
    pub identity: PackageIdentity,
    pub description: Description,
    pub exports: ExportMap,
    pub imports: Vec<ImportSpec>,
    pub s3: Vec<S3Registration>,
    pub dynlibs: Vec<NativeComponent>,
    pub lifecycle: LifecycleMetadata,
    pub binding_names: BindingNames,
    pub data: PackageData,
    pub files: Vec<String>,
    pub has_sysdata: bool,
}

impl PackageIndex {
    pub fn import_from(&self, local: &str) -> Option<(&str, &str)> {
        self.imports.iter().find_map(|import| match import {
            ImportSpec::From { package, bindings } => bindings
                .iter()
                .find(|binding| binding.local == local)
                .map(|binding| (package.as_str(), binding.remote.as_str())),
            ImportSpec::All { .. } => None,
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct BindingNames {
    ordered: Vec<BindingName>,
    members: HashSet<BindingName>,
}

impl BindingNames {
    pub fn contains(&self, name: &str) -> bool {
        self.members.contains(name)
    }

    pub fn iter(&self) -> std::slice::Iter<'_, BindingName> {
        self.ordered.iter()
    }

    pub fn len(&self) -> usize {
        self.ordered.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ordered.is_empty()
    }
}

impl FromIterator<BindingName> for BindingNames {
    fn from_iter<I: IntoIterator<Item = BindingName>>(names: I) -> Self {
        let ordered = names.into_iter().collect::<Vec<_>>();
        let members = ordered.iter().cloned().collect();
        Self { ordered, members }
    }
}

impl From<Vec<BindingName>> for BindingNames {
    fn from(names: Vec<BindingName>) -> Self {
        names.into_iter().collect()
    }
}

impl<'a> IntoIterator for &'a BindingNames {
    type Item = &'a BindingName;
    type IntoIter = std::slice::Iter<'a, BindingName>;

    fn into_iter(self) -> Self::IntoIter {
        self.ordered.iter()
    }
}
