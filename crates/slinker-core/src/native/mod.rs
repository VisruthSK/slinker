mod fixed;
mod library;
mod r_functions;

use crate::analysis::s4::class_named_by;
use crate::package::{
    BindingName, FixedObject, NativeFacts, NativeObstacle, NativeSafety, PackageName, SymbolName,
};
use crate::{Error, Result, Target, TargetEnvironment};
use aho_corasick::AhoCorasick;
use library::{CompiledLibrary, Import, ImportedSymbol};
use object::BinaryFormat;
use r_functions::{AuditedFunctions, Behavior};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const LOOKUP_FUNCTIONS: &[&str] = &[
    "GetProcAddress",
    "LdrGetProcedureAddress",
    "LdrGetProcedureAddressEx",
    "LdrGetProcedureAddressForCaller",
    "LdrLoadDll",
    "LoadLibraryA",
    "LoadLibraryExA",
    "LoadLibraryExW",
    "LoadLibraryW",
    "LoadModule",
    "LoadPackagedLibrary",
    "NSAddImage",
    "NSAddressOfSymbol",
    "NSLookupAndBindSymbol",
    "NSLookupSymbolInImage",
    "NSLookupSymbolInModule",
    "dlfunc",
    "dlmopen",
    "dlopen",
    "dlopen_from",
    "dlopen_preflight",
    "dlsym",
    "dlvsym",
];

const PACKAGE_LOOKUPS: &[&str] = &[
    ".__NAMESPACE__.",
    "R_FindNamespace",
    "R_GetCCallable",
    "R_IsNamespaceEnv",
    "R_NamespaceEnvSpec",
    "R_NamespaceRegistry",
    "R_getRegisteredNamespace",
    "asNamespace",
    "assignInMyNamespace",
    "assignInNamespace",
    "attachNamespace",
    "find.package",
    "fixInNamespace",
    "getExportedValue",
    "getFromNamespace",
    "getLoadedDLLs",
    "getNamespace",
    "isNamespace",
    "library(",
    "library.dynam",
    "library\0",
    "loadNamespace",
    "loadedNamespaces",
    "packageDescription",
    "packageVersion",
    "path.package",
    "require(",
    "require\0",
    "requireNamespace",
    "system.file",
    "unloadNamespace",
];

const CLASS_LOOKUPS: &[&str] = &[
    "R_check_class_and_super",
    "R_check_class_etc",
    "R_do_MAKE_CLASS",
    "R_do_new_object",
    "R_getClassDef",
    "R_getClassDef_R",
];

const LOADER_LIBRARIES: &[&str] = &["kernel32.dll", "kernelbase.dll", "ntdll.dll"];

pub(crate) struct NativeInspector {
    r_home: PathBuf,
    target: Target,
    runtime: OnceLock<std::result::Result<Runtime, NativeObstacle>>,
}

pub(crate) struct VisibleNames {
    pub(crate) bindings: BTreeSet<BindingName>,
    pub(crate) packages: BTreeSet<PackageName>,
}

struct Runtime {
    directory: PathBuf,
    name: String,
    exports: BTreeSet<String>,
    functions: AuditedFunctions,
}

enum Dependency {
    Trusted,
    Inspected(PathBuf),
    Missing,
}

impl NativeInspector {
    pub(crate) fn new(target: &TargetEnvironment) -> Self {
        Self {
            r_home: target.r_home.clone(),
            target: target.target.clone(),
            runtime: OnceLock::new(),
        }
    }

    pub(crate) fn inspect(
        &self,
        library: &Path,
        visible: impl FnOnce() -> Result<VisibleNames>,
    ) -> Result<NativeSafety> {
        let runtime = self
            .runtime
            .get_or_init(|| Runtime::open(&self.r_home, &self.target));
        let runtime = match runtime {
            Ok(runtime) => runtime,
            Err(obstacle) => return Ok(NativeSafety::Unproven(vec![obstacle.clone()])),
        };
        let mut inspection = Inspection {
            runtime,
            obstacles: Vec::new(),
            session_effects: BTreeSet::new(),
            sets_classes: false,
            runs_r: false,
            finds_classes: false,
            loaded_data: Vec::new(),
        };
        inspection.follow(library);
        let callbacks = if inspection.runs_r {
            inspection.named(&visible()?)?
        } else {
            Vec::new()
        };
        Ok(if inspection.obstacles.is_empty() {
            NativeSafety::Safe(NativeFacts {
                callbacks,
                returned_classes: (!inspection.sets_classes && !inspection.runs_r).then(Vec::new),
                session_effects: inspection.session_effects.into_iter().collect(),
            })
        } else {
            NativeSafety::Unproven(inspection.obstacles)
        })
    }
}

impl Runtime {
    fn open(r_home: &Path, target: &Target) -> std::result::Result<Self, NativeObstacle> {
        let functions = AuditedFunctions::for_r(&target.r_version).ok_or_else(|| {
            NativeObstacle::UnauditedR {
                version: target.r_version.clone(),
            }
        })?;
        let path = [
            "bin/x64/R.dll",
            "bin/R.dll",
            "lib/libR.so",
            "lib/libR.dylib",
        ]
        .into_iter()
        .map(|relative| r_home.join(relative))
        .find(|path| path.is_file())
        .ok_or_else(|| NativeObstacle::Unreadable {
            library: "R".into(),
            reason: "the target R has no shared library".into(),
        })?;
        let library = read(&path)?;
        Ok(Self {
            directory: directory_of(&path),
            name: file_name(&path),
            exports: library.exports,
            functions,
        })
    }

    fn provides(&self, format: BinaryFormat, import: &Import) -> bool {
        match (format, &import.library, &import.symbol) {
            (BinaryFormat::Pe, Some(library), _) => library.eq_ignore_ascii_case(&self.name),
            (_, _, ImportedSymbol::Name(name)) => self.exports.contains(name),
            (_, _, ImportedSymbol::Ordinal(_)) => true,
        }
    }

    fn locate(&self, library: &CompiledLibrary, directory: &Path, name: &str) -> Dependency {
        match library.format {
            BinaryFormat::Pe => self.locate_pe(directory, name),
            BinaryFormat::MachO => self.locate_mach_o(library, directory, name),
            _ => self.locate_elf(library, directory, name),
        }
    }

    fn locate_pe(&self, directory: &Path, name: &str) -> Dependency {
        let beside = directory.join(name);
        if beside.is_file() {
            return self.classify(beside);
        }
        let lowercase = name.to_ascii_lowercase();
        let system = std::env::var_os("SystemRoot")
            .is_some_and(|root| PathBuf::from(root).join("System32").join(name).is_file());
        if lowercase.starts_with("api-ms-win-")
            || lowercase.starts_with("ext-ms-")
            || self.directory.join(name).is_file()
            || system
        {
            Dependency::Trusted
        } else {
            Dependency::Missing
        }
    }

    fn locate_elf(&self, library: &CompiledLibrary, directory: &Path, name: &str) -> Dependency {
        if name.contains('/') {
            return self.classify(PathBuf::from(name));
        }
        library
            .search_paths
            .iter()
            .map(|path| {
                PathBuf::from(
                    path.replace("${ORIGIN}", &directory.to_string_lossy())
                        .replace("$ORIGIN", &directory.to_string_lossy()),
                )
            })
            .chain(std::iter::once(self.directory.clone()))
            .chain(system_directories())
            .map(|directory| directory.join(name))
            .find(|path| path.is_file())
            .map_or(Dependency::Missing, |path| self.classify(path))
    }

    fn locate_mach_o(&self, library: &CompiledLibrary, directory: &Path, name: &str) -> Dependency {
        if name.starts_with("/usr/lib/") || name.starts_with("/System/Library/") {
            return Dependency::Trusted;
        }
        let expand = |path: &str| {
            path.strip_prefix("@loader_path/")
                .map_or_else(|| PathBuf::from(path), |relative| directory.join(relative))
        };
        let candidates = match name.strip_prefix("@rpath/") {
            Some(relative) => library
                .search_paths
                .iter()
                .map(|path| expand(path).join(relative))
                .chain(std::iter::once(self.directory.join(relative)))
                .collect(),
            None => vec![expand(name)],
        };
        candidates
            .into_iter()
            .find(|path| path.is_file())
            .map_or(Dependency::Missing, |path| self.classify(path))
    }

    fn classify(&self, path: PathBuf) -> Dependency {
        let directory = directory_of(&path);
        if directory == self.directory || system_directories().any(|system| system == directory) {
            Dependency::Trusted
        } else if path.is_file() {
            Dependency::Inspected(path)
        } else {
            Dependency::Missing
        }
    }
}

fn system_directories() -> impl Iterator<Item = PathBuf> {
    let multiarch = format!("{}-linux-gnu", std::env::consts::ARCH);
    [
        PathBuf::from("/lib"),
        PathBuf::from("/usr/lib"),
        PathBuf::from("/lib64"),
        PathBuf::from("/usr/lib64"),
        Path::new("/lib").join(&multiarch),
        Path::new("/usr/lib").join(&multiarch),
    ]
    .into_iter()
    .filter(|_| cfg!(target_os = "linux"))
    .filter_map(|directory| dunce::canonicalize(directory).ok())
}

fn directory_of(path: &Path) -> PathBuf {
    let directory = path.parent().unwrap_or(path);
    dunce::canonicalize(directory).unwrap_or_else(|_| directory.to_path_buf())
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

pub(crate) fn fixed_results(library: &Path) -> BTreeMap<SymbolName, FixedObject> {
    std::fs::read(library)
        .map_err(|error| error.to_string())
        .and_then(|data| fixed::fixed_results(&data))
        .unwrap_or_default()
}

pub(crate) fn names_in_code(
    library: &Path,
    mut names: BTreeSet<BindingName>,
) -> Result<BTreeSet<BindingName>> {
    names.insert("return".into());
    names.remove("");
    let names = names.into_iter().collect::<Vec<_>>();
    let search = search_for(
        &names
            .iter()
            .map(|name| format!("{name}\0"))
            .collect::<Vec<_>>(),
    )?;
    let data = read(library).map_or_else(|_| Vec::new(), |library| library.loaded_data);
    Ok(data
        .iter()
        .flat_map(|segment| search.find_overlapping_iter(segment))
        .map(|matched| names[matched.pattern().as_usize()].clone())
        .collect())
}

fn read(path: &Path) -> std::result::Result<CompiledLibrary, NativeObstacle> {
    std::fs::read(path)
        .map_err(|error| error.to_string())
        .and_then(|data| CompiledLibrary::parse(&data))
        .map_err(|reason| NativeObstacle::Unreadable {
            library: file_name(path),
            reason,
        })
}

fn search_for<T: AsRef<str>>(texts: &[T]) -> Result<AhoCorasick> {
    AhoCorasick::new(texts.iter().map(|text| text.as_ref().as_bytes()))
        .map_err(|error| Error::Analysis(format!("search compiled code for names: {error}")))
}

struct Inspection<'a> {
    runtime: &'a Runtime,
    obstacles: Vec<NativeObstacle>,
    session_effects: BTreeSet<SymbolName>,
    sets_classes: bool,
    runs_r: bool,
    finds_classes: bool,
    loaded_data: Vec<(String, Vec<Vec<u8>>)>,
}

impl Inspection<'_> {
    fn follow(&mut self, library: &Path) {
        let mut seen = HashSet::new();
        let mut pending = vec![library.to_path_buf()];
        while let Some(path) = pending.pop() {
            if !seen.insert(dunce::canonicalize(&path).unwrap_or_else(|_| path.clone())) {
                continue;
            }
            let library = match read(&path) {
                Ok(library) => library,
                Err(obstacle) => {
                    self.obstacles.push(obstacle);
                    continue;
                }
            };
            let name = file_name(&path);
            self.imports(&name, &library);
            for dependency in &library.dependencies {
                match self
                    .runtime
                    .locate(&library, &directory_of(&path), dependency)
                {
                    Dependency::Trusted => {}
                    Dependency::Inspected(path) => pending.push(path),
                    Dependency::Missing => self.obstacles.push(NativeObstacle::UnknownLibrary {
                        library: name.clone(),
                        dependency: dependency.clone(),
                    }),
                }
            }
            self.loaded_data.push((name, library.loaded_data));
        }
    }

    fn named(&mut self, visible: &VisibleNames) -> Result<Vec<BindingName>> {
        let lookups = PACKAGE_LOOKUPS
            .iter()
            .map(|text| (*text).to_owned())
            .chain(
                visible
                    .packages
                    .iter()
                    .map(|package| format!("{package}::")),
            )
            .collect::<Vec<_>>();
        let bindings = visible
            .bindings
            .iter()
            .filter(|binding| !binding.is_empty())
            .collect::<Vec<_>>();
        let lookup_search = search_for(&lookups)?;
        let named_as = bindings
            .iter()
            .map(|binding| match class_named_by(binding) {
                Some(class) if self.finds_classes => class,
                _ => binding.as_str(),
            })
            .collect::<Vec<_>>();
        let binding_search = search_for(&named_as)?;
        let mut named = BTreeSet::new();
        for (library, segments) in &self.loaded_data {
            let mut found = BTreeSet::new();
            for segment in segments {
                for matched in lookup_search.find_overlapping_iter(segment) {
                    found.insert(matched.pattern().as_usize());
                }
                for matched in binding_search.find_overlapping_iter(segment) {
                    named.insert(matched.pattern().as_usize());
                }
            }
            for index in found {
                self.obstacles.push(NativeObstacle::PackageLookup {
                    library: library.clone(),
                    text: lookups[index].trim_end_matches('\0').to_owned(),
                });
            }
        }
        Ok(named
            .into_iter()
            .map(|index| bindings[index].clone())
            .collect())
    }

    fn imports(&mut self, library: &str, compiled: &CompiledLibrary) {
        let interposed = compiled
            .exports
            .iter()
            .filter(|_| compiled.format == BinaryFormat::Elf)
            .map(|name| Import {
                library: None,
                symbol: ImportedSymbol::Name(name.clone()),
            });
        for import in compiled.imports.iter().cloned().chain(interposed) {
            let from_loader = import.library.as_ref().is_some_and(|library| {
                LOADER_LIBRARIES
                    .iter()
                    .any(|loader| library.eq_ignore_ascii_case(loader))
            });
            let from_r = self.runtime.provides(compiled.format, &import);
            let symbol = match import.symbol {
                ImportedSymbol::Name(name) => name,
                ImportedSymbol::Ordinal(ordinal) => {
                    if from_r || from_loader {
                        self.obstacles.push(NativeObstacle::UnknownOrdinal {
                            library: library.to_owned(),
                            provider: import.library.unwrap_or_default(),
                            ordinal,
                        });
                    }
                    continue;
                }
            };
            if LOOKUP_FUNCTIONS.contains(&symbol.as_str()) {
                self.obstacles.push(NativeObstacle::RuntimeLookup {
                    library: library.to_owned(),
                    symbol: symbol.into(),
                });
            } else if from_r {
                match self.runtime.functions.behavior(&symbol) {
                    Some(Behavior::Passive) => {}
                    Some(Behavior::SetsClass) => self.sets_classes = true,
                    Some(Behavior::SessionEffect) => {
                        self.session_effects.insert(symbol.into());
                    }
                    None => {
                        self.runs_r = true;
                        self.finds_classes |= CLASS_LOOKUPS.contains(&symbol.as_str());
                        self.session_effects.insert(symbol.into());
                    }
                }
            }
        }
    }
}
