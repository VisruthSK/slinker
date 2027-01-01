use crate::Version;
use crate::analysis::{Edge, Graph, Node, NodeId, UnidentifiedCall};
pub use crate::package::{
    BindingName, ClassName, CodeForm, ComponentName, DatasetName, GenericName, PackageId,
    PackageIdentity, PackageName, PackageRole, ResourcePath,
};

use crate::package::{BindingOrigin, DataSetId, Digest, SymbolName};
use crate::package::{NativeInterface, NativeRegistration, NativeSymbolBinding};
use crate::syntax::TextRange;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

pub(crate) const ROOT_RUNTIME_BINDING: &str = ".slinker_runtime";
pub(crate) const ROOT_ON_LOAD_BINDING: &str = ".slinker_original_on_load";

macro_rules! id_type {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
        pub struct $name(u32);

        impl $name {
            fn from_index(index: usize) -> Self {
                Self(u32::try_from(index).expect("linked IR table exceeds u32"))
            }

            fn index(self) -> usize {
                self.0 as usize
            }
        }
    };
}

id_type!(NamespaceId);
id_type!(BindingId);
id_type!(CodeId);
id_type!(CodeOccurrenceId);
id_type!(S3RegistrationId);
id_type!(ResourceId);
id_type!(PayloadBundleId);

#[derive(Clone, Debug)]
pub enum PackageIr {
    Root {
        build_identity: PackageIdentity,
    },
    Linked {
        build_identity: PackageIdentity,
        namespace_key: PrivateNamespaceKey,
    },
    External {
        analyzed_identity: PackageIdentity,
        contract: ExternalPackageContract,
    },
}

impl PackageIr {
    pub fn role(&self) -> PackageRole {
        match self {
            Self::Root { .. } => PackageRole::Root,
            Self::Linked { .. } => PackageRole::Linked,
            Self::External { .. } => PackageRole::External,
        }
    }

    pub fn identity(&self) -> &PackageIdentity {
        match self {
            Self::Root { build_identity } | Self::Linked { build_identity, .. } => build_identity,
            Self::External {
                analyzed_identity, ..
            } => analyzed_identity,
        }
    }

    pub fn registered_namespace(&self) -> RegisteredNamespace<'_> {
        match self {
            Self::Root { build_identity } => RegisteredNamespace::Package(&build_identity.name),
            Self::External {
                analyzed_identity, ..
            } => RegisteredNamespace::Package(&analyzed_identity.name),
            Self::Linked { namespace_key, .. } => RegisteredNamespace::Private(namespace_key),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PrivateNamespaceKey(String);

impl PrivateNamespaceKey {
    fn derive(root: &PackageName, linked: &PackageName) -> Self {
        Self(format!("{root}:{linked}"))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RegisteredNamespace<'a> {
    Package(&'a PackageName),
    Private(&'a PrivateNamespaceKey),
}

impl<'a> RegisteredNamespace<'a> {
    pub fn as_str(&self) -> &'a str {
        match self {
            Self::Package(name) => name.as_str(),
            Self::Private(key) => key.as_str(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExternalPackageContract {
    pub package: PackageName,
    pub platform: bool,
    pub requirements: Vec<crate::Relation>,
}

#[derive(Clone, Debug)]
pub struct Binding {
    pub name: BindingName,
    pub state: LinkBindingState,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LinkBindingState {
    Unbound {
        namespace: NamespaceId,
    },
    Source {
        namespace: NamespaceId,
        code: CodeId,
        origin: BindingOrigin,
    },
    Payload {
        namespace: NamespaceId,
        origin: BindingOrigin,
    },
    External {
        namespace: NamespaceId,
        access: ExternalBindingAccess,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExternalBindingAccess {
    Exported,
    Internal,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ExportTable {
    names: Vec<BindingName>,
}

impl ExportTable {
    pub fn new(mut names: Vec<BindingName>) -> Self {
        names.sort();
        names.dedup();
        Self { names }
    }

    pub fn names(&self) -> &[BindingName] {
        &self.names
    }
}

#[derive(Clone, Copy, Debug)]
pub enum LinkNamespaceState {
    Root { payload: Option<PayloadBundleId> },
    Linked { payload: Option<PayloadBundleId> },
    External,
}

impl LinkNamespaceState {
    pub fn payload(self) -> Option<PayloadBundleId> {
        match self {
            Self::Root { payload } | Self::Linked { payload } => payload,
            Self::External => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MaterializedRole {
    Root,
    Linked,
}

#[derive(Clone, Debug)]
pub struct Namespace {
    pub package: PackageId,
    pub bindings: BTreeMap<BindingName, BindingId>,
    pub imports: BTreeMap<BindingName, ImportSlotIr>,
    pub import_records: Vec<ImportRecordIr>,
    pub state: LinkNamespaceState,
    pub s3_registrations: Vec<S3RegistrationId>,
}

#[derive(Clone, Debug)]
pub struct ImportRecordIr {
    pub package: PackageName,
    pub names: Vec<(BindingName, BindingName)>,
}

#[derive(Clone, Debug)]
pub enum ImportSlotIr {
    Bound(BindingId),
    Removed(RemovedImportIr),
}

pub type DroppedImports = BTreeMap<BindingName, RemovedImportIr>;

impl Namespace {
    pub fn dropped_imports(&self) -> DroppedImports {
        self.imports
            .iter()
            .filter_map(|(local, slot)| match slot {
                ImportSlotIr::Removed(removed) => Some((local.clone(), removed.clone())),
                ImportSlotIr::Bound(_) => None,
            })
            .collect()
    }
}

#[derive(Clone, Debug)]
pub struct RemovedImportIr {
    pub package: PackageName,
    pub binding: BindingName,
}

#[derive(Clone, Debug)]
pub struct ImportBindingIr {
    pub local: BindingName,
    pub target: BindingId,
}

#[derive(Clone, Debug)]
pub struct PayloadBundleIr {
    namespace: NamespaceId,
    bindings: Vec<BindingId>,
    closure_patches: Vec<PayloadClosurePatch>,
    dependencies: BTreeSet<PayloadDependency>,
}

impl PayloadBundleIr {
    pub fn namespace(&self) -> NamespaceId {
        self.namespace
    }

    pub fn bindings(&self) -> &[BindingId] {
        &self.bindings
    }

    pub fn closure_patches(&self) -> &[PayloadClosurePatch] {
        &self.closure_patches
    }

    pub fn dependencies(&self) -> &BTreeSet<PayloadDependency> {
        &self.dependencies
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum PayloadDependency {
    Linked(NamespaceId),
    External(NamespaceId),
}

impl PayloadDependency {
    pub fn namespace(self) -> NamespaceId {
        match self {
            Self::Linked(namespace) | Self::External(namespace) => namespace,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InvalidPayloadDependency {
    RootNamespace,
}

#[derive(Clone, Debug)]
pub struct CodeIr {
    form: CodeForm,
    source: Arc<str>,
    value_start: Option<usize>,
    occurrences: Vec<TextRange>,
    normalized_shape: Digest,
}

impl CodeIr {
    pub fn new(
        form: CodeForm,
        source: Arc<str>,
        normalized_shape: Digest,
        value_start: Option<usize>,
    ) -> Self {
        Self {
            form,
            value_start,
            source,
            occurrences: Vec::new(),
            normalized_shape,
        }
    }

    pub fn form(&self) -> CodeForm {
        self.form
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn assigned_value_start(&self) -> Option<usize> {
        self.value_start
    }

    pub fn occurrence(&self, id: CodeOccurrenceId) -> TextRange {
        self.occurrences[id.index()]
    }

    pub fn normalized_shape(&self) -> &Digest {
        &self.normalized_shape
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CodeSite {
    pub code: CodeId,
    pub occurrence: CodeOccurrenceId,
}

#[derive(Clone, Debug)]
pub struct Relocation {
    pub site: CodeSite,
    pub target: RelocationTarget,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum NamespaceOperator {
    Exported,
    Internal,
}

impl NamespaceOperator {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Exported => "::",
            Self::Internal => ":::",
        }
    }
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct QualifiedName {
    pub operator: NamespaceOperator,
    pub package: PackageName,
    pub name: BindingName,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BindingLookup {
    Exported {
        exporter: PackageId,
        name: BindingName,
    },
    Internal,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RelocationTarget {
    Binding {
        target: BindingId,
        lookup: BindingLookup,
    },
    RequireNamespace {
        loaded: Option<PackageId>,
    },
    Namespace {
        package: PackageId,
        operation: NamespaceOperation,
    },
    PackageVersion {
        version: Version,
    },
    Resource {
        target: ResourceId,
    },
    AbsentResource,
    DroppedOption,
    RenamedOption,
    OptionLookup {
        names: BTreeSet<BindingName>,
    },
    LoadedQuery,
    AskedWhileRunning {
        question: PackageQuestion,
        linked: BTreeSet<PackageId>,
    },
    NamespaceArgument {
        package: PackageId,
    },
    DescriptionArgument {
        description: ResourceId,
    },
    Dataset {
        package: PackageId,
        dataset: DatasetName,
    },
    DataArgument {
        package: PackageId,
    },
    NativeSymbol {
        package: PackageId,
        component: ComponentName,
        symbol: SymbolName,
        interface: NativeInterface,
    },
    NativeLibrary {
        package: PackageId,
        component: ComponentName,
    },
    InstalledQuery {
        check: bool,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PackageQuestion {
    CanBeLoaded,
    IsLoaded,
    Version,
    Namespace,
    Folder,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NamespaceOperation {
    Load,
    Get,
    As,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InvalidRelocation {
    OutsideCode,
    Overlap,
    UncarriedDataset,
}

impl std::fmt::Display for InvalidRelocation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OutsideCode => f.write_str("relocation occurrence lies outside its code unit"),
            Self::Overlap => f.write_str("relocation occurrences overlap in one code unit"),
            Self::UncarriedDataset => {
                f.write_str("relocation names a dataset that the program does not carry")
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct LinkedNativeLoadIr {
    pub component: ComponentName,
    pub alias: String,
    pub library: ResourcePath,
    pub symbols: Vec<NativeSymbolBinding>,
}

#[derive(Clone, Debug)]
pub struct RootDynLibIr {
    pub component: ComponentName,
    pub registration: Option<NativeRegistration>,
    pub symbols: Vec<NativeSymbolBinding>,
}

#[derive(Clone, Debug)]
pub struct NamespaceActivationIr {
    pub namespace: NamespaceId,
    pub loads_first: Vec<NamespaceLoad>,
    pub on_load: Option<BindingId>,
    pub native_loads: Vec<LinkedNativeLoadIr>,
    pub exports: ExportTable,
    pub removed_bindings: Vec<BindingName>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NamespaceLoad {
    Linked(NamespaceId),
    External(PackageId),
}

#[derive(Clone, Debug)]
pub struct RootArtifactIr {
    pub description: Option<Arc<str>>,
    pub exports: ExportTable,
    pub dynlibs: Vec<RootDynLibIr>,
    pub on_load: Option<BindingId>,
    pub load: RootLoadIr,
}

#[derive(Clone, Debug)]
pub struct RootLoadIr {
    namespace_imports: Vec<ImportBindingIr>,
    namespace_s3: Vec<S3RegistrationId>,
    loads_first: Vec<NamespaceLoad>,
    bootstrap_s3: Vec<S3RegistrationId>,
}

impl RootLoadIr {
    pub fn namespace_imports(&self) -> &[ImportBindingIr] {
        &self.namespace_imports
    }

    pub fn namespace_s3(&self) -> &[S3RegistrationId] {
        &self.namespace_s3
    }

    pub fn loads_first(&self) -> &[NamespaceLoad] {
        &self.loads_first
    }

    pub fn bootstrap_s3(&self) -> &[S3RegistrationId] {
        &self.bootstrap_s3
    }
}

#[derive(Clone, Debug)]
pub struct GenericId {
    pub home: GenericHome,
    pub name: GenericName,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GenericHome {
    Lexical,
    Program(PackageId),
    Optional(PackageName),
}

#[derive(Clone, Debug)]
pub struct S3RegistrationIr {
    pub owner_namespace: NamespaceId,
    pub generic: GenericId,
    pub class: ClassName,
    pub method: BindingId,
}

#[derive(Clone, Debug)]
pub struct ResourceIr {
    pub package: PackageId,
    pub path: ResourcePath,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DatasetLibraryIr {
    objects: BTreeSet<DatasetName>,
    sets: BTreeMap<DataSetId, Vec<DatasetName>>,
}

impl DatasetLibraryIr {
    pub fn objects(&self) -> &BTreeSet<DatasetName> {
        &self.objects
    }

    pub fn sets(&self) -> &BTreeMap<DataSetId, Vec<DatasetName>> {
        &self.sets
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InvalidDataset {
    NotLinked(PackageId),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "name", rename_all = "snake_case")]
pub enum ObjectStep {
    Environment,
    Parent,
    Binding(BindingName),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClosureHome {
    Namespace,
    Reached {
        root: BindingName,
        steps: Vec<ObjectStep>,
    },
}

#[derive(Clone, Debug)]
pub struct PayloadClosurePatch {
    pub home: ClosureHome,
    pub binding: BindingName,
    pub code: CodeId,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TargetContract {
    pub r_version: String,
    pub platform: String,
    pub arch: String,
}

#[derive(Debug)]
pub struct ProgramIr {
    target: TargetContract,
    root_package: PackageId,
    packages: BTreeMap<PackageId, PackageIr>,
    namespaces: Vec<Namespace>,
    bindings: Vec<Binding>,
    codes: Vec<CodeIr>,
    activations: Vec<NamespaceActivationIr>,
    s3_registrations: Vec<S3RegistrationIr>,
    resources: Vec<ResourceIr>,
    dataset_libraries: BTreeMap<PackageId, DatasetLibraryIr>,
    payload_bundles: Vec<PayloadBundleIr>,
    relocations: Vec<Relocation>,
    kept_accesses: BTreeMap<QualifiedName, RelocationTarget>,
    root_artifact: RootArtifactIr,
}

impl ProgramIr {
    pub fn kept_accesses(&self) -> &BTreeMap<QualifiedName, RelocationTarget> {
        &self.kept_accesses
    }

    pub fn builder(
        target: TargetContract,
        root: PackageId,
        root_identity: PackageIdentity,
    ) -> ProgramBuilder {
        ProgramBuilder::new(target, root, root_identity)
    }

    pub fn target(&self) -> &TargetContract {
        &self.target
    }

    pub fn root_package(&self) -> PackageId {
        self.root_package
    }

    pub fn packages(&self) -> impl Iterator<Item = (PackageId, &PackageIr)> {
        self.packages.iter().map(|(id, package)| (*id, package))
    }

    pub fn namespaces(&self) -> &[Namespace] {
        &self.namespaces
    }

    pub fn bindings(&self) -> &[Binding] {
        &self.bindings
    }

    pub fn codes(&self) -> &[CodeIr] {
        &self.codes
    }

    pub fn indexed_codes(&self) -> impl Iterator<Item = (CodeId, &CodeIr)> {
        self.codes
            .iter()
            .enumerate()
            .map(|(index, code)| (CodeId::from_index(index), code))
    }

    pub fn activations(&self) -> &[NamespaceActivationIr] {
        &self.activations
    }

    pub fn s3_registrations(&self) -> &[S3RegistrationIr] {
        &self.s3_registrations
    }

    pub fn resources(&self) -> &[ResourceIr] {
        &self.resources
    }

    pub fn indexed_resources(&self) -> impl Iterator<Item = (ResourceId, &ResourceIr)> {
        self.resources
            .iter()
            .enumerate()
            .map(|(index, resource)| (ResourceId::from_index(index), resource))
    }

    pub fn dataset_libraries(&self) -> impl Iterator<Item = (PackageId, &DatasetLibraryIr)> {
        self.dataset_libraries
            .iter()
            .map(|(package, library)| (*package, library))
    }

    pub fn payload_bundles(&self) -> &[PayloadBundleIr] {
        &self.payload_bundles
    }

    pub fn indexed_payload_bundles(
        &self,
    ) -> impl Iterator<Item = (PayloadBundleId, &PayloadBundleIr)> {
        self.payload_bundles
            .iter()
            .enumerate()
            .map(|(index, bundle)| (PayloadBundleId::from_index(index), bundle))
    }

    pub fn payload_bundle(&self, id: PayloadBundleId) -> &PayloadBundleIr {
        &self.payload_bundles[id.index()]
    }

    pub fn relocations(&self) -> &[Relocation] {
        &self.relocations
    }

    pub fn root_artifact(&self) -> &RootArtifactIr {
        &self.root_artifact
    }

    pub fn package(&self, id: PackageId) -> &PackageIr {
        &self.packages[&id]
    }

    pub fn namespace(&self, id: NamespaceId) -> &Namespace {
        &self.namespaces[id.index()]
    }

    pub fn root_namespace(&self) -> &Namespace {
        self.namespaces
            .iter()
            .find(|namespace| matches!(namespace.state, LinkNamespaceState::Root { .. }))
            .expect("ProgramIr has one Root namespace")
    }

    pub fn binding(&self, id: BindingId) -> &Binding {
        &self.bindings[id.index()]
    }

    pub fn binding_namespace(&self, id: BindingId) -> NamespaceId {
        match &self.binding(id).state {
            LinkBindingState::Unbound { namespace }
            | LinkBindingState::Source { namespace, .. }
            | LinkBindingState::Payload { namespace, .. }
            | LinkBindingState::External { namespace, .. } => *namespace,
        }
    }

    pub fn code(&self, id: CodeId) -> &CodeIr {
        &self.codes[id.index()]
    }

    pub fn s3_registration(&self, id: S3RegistrationId) -> &S3RegistrationIr {
        &self.s3_registrations[id.index()]
    }

    pub fn resource(&self, id: ResourceId) -> &ResourceIr {
        &self.resources[id.index()]
    }
}

pub struct ProgramBuilder {
    target: TargetContract,
    packages: BTreeMap<PackageId, PackageIr>,
    namespaces: Vec<Namespace>,
    bindings: Vec<Binding>,
    codes: Vec<CodeIr>,
    activations: Vec<NamespaceActivationIr>,
    s3_registrations: Vec<S3RegistrationIr>,
    resources: Vec<ResourceIr>,
    dataset_libraries: BTreeMap<PackageId, DatasetLibraryIr>,
    payload_bundles: Vec<PayloadBundleIr>,
    relocations: Vec<Relocation>,
    kept_accesses: BTreeMap<QualifiedName, RelocationTarget>,
    root_package: PackageId,
}

#[derive(Debug)]
pub struct FinalizedNamespace {
    pub namespace: NamespaceId,
    pub bindings: BTreeMap<BindingName, BindingId>,
}

#[derive(Clone, Debug)]
pub enum MaterializedSlot {
    Unbound,
    Source(CodeIr, BindingOrigin),
    Payload(BindingOrigin),
}

impl ProgramBuilder {
    fn new(target: TargetContract, root: PackageId, root_identity: PackageIdentity) -> Self {
        Self {
            target,
            packages: BTreeMap::from([(
                root,
                PackageIr::Root {
                    build_identity: root_identity,
                },
            )]),
            namespaces: Vec::new(),
            bindings: Vec::new(),
            codes: Vec::new(),
            activations: Vec::new(),
            s3_registrations: Vec::new(),
            resources: Vec::new(),
            dataset_libraries: BTreeMap::new(),
            payload_bundles: Vec::new(),
            relocations: Vec::new(),
            kept_accesses: BTreeMap::new(),
            root_package: root,
        }
    }

    pub fn add_linked_package(&mut self, id: PackageId, build_identity: PackageIdentity) {
        let namespace_key = PrivateNamespaceKey::derive(
            &self.packages[&self.root_package].identity().name,
            &build_identity.name,
        );
        self.insert_package(
            id,
            PackageIr::Linked {
                build_identity,
                namespace_key,
            },
        );
    }

    pub fn add_external_package(
        &mut self,
        id: PackageId,
        analyzed_identity: PackageIdentity,
        contract: ExternalPackageContract,
    ) {
        self.insert_package(
            id,
            PackageIr::External {
                analyzed_identity,
                contract,
            },
        );
    }

    fn insert_package(&mut self, id: PackageId, package: PackageIr) {
        assert!(
            self.packages.insert(id, package).is_none(),
            "one PackageIr per PackageId"
        );
    }

    pub fn add_namespace(&mut self, namespace: Namespace) -> NamespaceId {
        let id = NamespaceId::from_index(self.namespaces.len());
        self.namespaces.push(namespace);
        id
    }

    pub fn finish_materialized_namespace(
        &mut self,
        package: PackageId,
        role: MaterializedRole,
        slots: impl IntoIterator<Item = (BindingName, MaterializedSlot)>,
    ) -> FinalizedNamespace {
        let namespace = NamespaceId::from_index(self.namespaces.len());
        let mut bindings = BTreeMap::new();
        let mut payload = Vec::new();
        for (name, slot) in slots {
            let carried = matches!(slot, MaterializedSlot::Payload(_));
            let state = match slot {
                MaterializedSlot::Unbound => LinkBindingState::Unbound { namespace },
                MaterializedSlot::Source(code, origin) => LinkBindingState::Source {
                    namespace,
                    code: self.add_code(code),
                    origin,
                },
                MaterializedSlot::Payload(origin) => {
                    LinkBindingState::Payload { namespace, origin }
                }
            };
            let binding = self.add_binding(Binding {
                name: name.clone(),
                state,
            });
            if carried {
                payload.push(binding);
            }
            assert!(
                bindings.insert(name, binding).is_none(),
                "duplicate namespace slot"
            );
        }
        let payload = (!payload.is_empty()).then(|| {
            let id = PayloadBundleId::from_index(self.payload_bundles.len());
            self.payload_bundles.push(PayloadBundleIr {
                namespace,
                bindings: payload,
                closure_patches: Vec::new(),
                dependencies: BTreeSet::new(),
            });
            id
        });
        let id = self.add_namespace(Namespace {
            package,
            bindings: bindings.clone(),
            imports: BTreeMap::new(),
            import_records: Vec::new(),
            state: match role {
                MaterializedRole::Root => LinkNamespaceState::Root { payload },
                MaterializedRole::Linked => LinkNamespaceState::Linked { payload },
            },
            s3_registrations: Vec::new(),
        });
        assert_eq!(id, namespace);
        FinalizedNamespace {
            namespace,
            bindings,
        }
    }

    pub fn finish_external_namespace(
        &mut self,
        package: PackageId,
        bindings: impl IntoIterator<Item = (BindingName, ExternalBindingAccess)>,
    ) -> FinalizedNamespace {
        let namespace = NamespaceId::from_index(self.namespaces.len());
        let mut slots = BTreeMap::new();
        for (name, access) in bindings {
            let binding = self.add_binding(Binding {
                name: name.clone(),
                state: LinkBindingState::External { namespace, access },
            });
            assert!(
                slots.insert(name, binding).is_none(),
                "duplicate external binding"
            );
        }
        let id = self.add_namespace(Namespace {
            package,
            bindings: slots.clone(),
            imports: BTreeMap::new(),
            import_records: Vec::new(),
            state: LinkNamespaceState::External,
            s3_registrations: Vec::new(),
        });
        assert_eq!(id, namespace);
        FinalizedNamespace {
            namespace,
            bindings: slots,
        }
    }

    pub fn add_binding(&mut self, binding: Binding) -> BindingId {
        let id = BindingId::from_index(self.bindings.len());
        self.bindings.push(binding);
        id
    }

    pub fn add_code(&mut self, code: CodeIr) -> CodeId {
        let id = CodeId::from_index(self.codes.len());
        self.codes.push(code);
        id
    }

    pub fn add_activation(&mut self, activation: NamespaceActivationIr) {
        self.activations.push(activation);
    }

    pub fn add_s3_registration(&mut self, registration: S3RegistrationIr) -> S3RegistrationId {
        let id = S3RegistrationId::from_index(self.s3_registrations.len());
        self.s3_registrations.push(registration);
        id
    }

    pub fn attach_s3_registration(
        &mut self,
        namespace: NamespaceId,
        generic: GenericId,
        class: ClassName,
        method: BindingId,
    ) -> S3RegistrationId {
        let registration = self.add_s3_registration(S3RegistrationIr {
            owner_namespace: namespace,
            generic,
            class,
            method,
        });
        self.namespaces[namespace.index()]
            .s3_registrations
            .push(registration);
        registration
    }

    pub fn root_load(&self, root: NamespaceId, loads_first: Vec<NamespaceLoad>) -> RootLoadIr {
        let owner = &self.namespaces[root.index()];
        let bootstrap_registers_unlisted_methods =
            loads_an_external(&loads_first) || self.activation_registers_unlisted_methods();
        let mut load = RootLoadIr {
            namespace_imports: Vec::new(),
            namespace_s3: Vec::new(),
            loads_first,
            bootstrap_s3: Vec::new(),
        };
        for (local, slot) in &owner.imports {
            if let ImportSlotIr::Bound(target) = slot
                && self.is_imported_by_namespace(*target)
            {
                load.namespace_imports.push(ImportBindingIr {
                    local: local.clone(),
                    target: *target,
                });
            }
        }
        for &id in &owner.s3_registrations {
            let registration = &self.s3_registrations[id.index()];
            let generic_bound = match &registration.generic.home {
                GenericHome::Program(package) => match self.packages[package] {
                    PackageIr::Root { .. } => {
                        self.bound_before_bootstrap(root, &registration.generic.name)
                    }
                    PackageIr::Linked { .. } => false,
                    PackageIr::External { .. } => true,
                },
                GenericHome::Optional(_) => true,
                GenericHome::Lexical => {
                    self.bound_before_bootstrap(root, &registration.generic.name)
                }
            };
            let stage = if !bootstrap_registers_unlisted_methods
                && !self.linked_package_registers(registration)
                && generic_bound
                && self.bound_before_bootstrap(root, self.binding_name(registration.method))
            {
                &mut load.namespace_s3
            } else {
                &mut load.bootstrap_s3
            };
            stage.push(id);
        }
        load
    }

    fn activation_registers_unlisted_methods(&self) -> bool {
        self.activations
            .iter()
            .any(|activation| activation.on_load.is_some() || loads_an_external(&activation.loads_first))
            || self.payload_bundles.iter().any(|bundle| {
                bundle
                    .dependencies
                    .iter()
                    .any(|dependency| matches!(dependency, PayloadDependency::External(_)))
            })
            || self
                .namespaces
                .iter()
                .filter(|namespace| matches!(namespace.state, LinkNamespaceState::Linked { .. }))
                .flat_map(|namespace| namespace.imports.values())
                .any(|slot| {
                    matches!(slot, ImportSlotIr::Bound(target) if !self.is_linked_binding(*target))
                })
    }

    fn linked_package_registers(&self, registration: &S3RegistrationIr) -> bool {
        self.s3_registrations.iter().any(|other| {
            other.owner_namespace != registration.owner_namespace
                && other.generic.name == registration.generic.name
                && other.class == registration.class
        })
    }

    fn bound_before_bootstrap(&self, root: NamespaceId, name: &str) -> bool {
        let owner = &self.namespaces[root.index()];
        match owner
            .bindings
            .get(name)
            .map(|binding| &self.bindings[binding.index()].state)
        {
            Some(LinkBindingState::Source { origin, .. }) => *origin == BindingOrigin::Code,
            Some(LinkBindingState::Payload { .. }) => false,
            _ => match owner.imports.get(name) {
                None => true,
                Some(ImportSlotIr::Bound(target)) => self.is_imported_by_namespace(*target),
                Some(ImportSlotIr::Removed(_)) => false,
            },
        }
    }

    fn is_imported_by_namespace(&self, binding: BindingId) -> bool {
        let package = self.namespaces[self.binding_namespace(binding).index()].package;
        matches!(
            &self.packages[&package],
            PackageIr::External { contract, .. } if contract.platform
        )
    }

    fn is_linked_binding(&self, binding: BindingId) -> bool {
        matches!(
            self.namespaces[self.binding_namespace(binding).index()].state,
            LinkNamespaceState::Linked { .. }
        )
    }

    pub fn set_imports(
        &mut self,
        namespace: NamespaceId,
        imports: BTreeMap<BindingName, ImportSlotIr>,
        import_records: Vec<ImportRecordIr>,
    ) {
        let namespace = &mut self.namespaces[namespace.index()];
        namespace.imports = imports;
        namespace.import_records = import_records;
    }

    pub fn payload_bundle(&self, namespace: NamespaceId) -> Option<PayloadBundleId> {
        self.namespaces[namespace.index()].state.payload()
    }

    pub fn add_payload_closure(
        &mut self,
        bundle: PayloadBundleId,
        home: ClosureHome,
        binding: BindingName,
        code: CodeIr,
    ) -> CodeId {
        let code = self.add_code(code);
        self.payload_bundles[bundle.index()]
            .closure_patches
            .push(PayloadClosurePatch {
                home,
                binding,
                code,
            });
        code
    }

    pub fn attach_payload_dependency(
        &mut self,
        bundle: PayloadBundleId,
        namespace: NamespaceId,
    ) -> Result<Option<PayloadDependency>, InvalidPayloadDependency> {
        let bundle = &mut self.payload_bundles[bundle.index()];
        if bundle.namespace == namespace {
            return Ok(None);
        }
        let dependency = match self.namespaces[namespace.index()].state {
            LinkNamespaceState::Root { .. } => return Err(InvalidPayloadDependency::RootNamespace),
            LinkNamespaceState::Linked { .. } => PayloadDependency::Linked(namespace),
            LinkNamespaceState::External => PayloadDependency::External(namespace),
        };
        bundle.dependencies.insert(dependency);
        Ok(Some(dependency))
    }

    pub fn carry_dataset(
        &mut self,
        package: PackageId,
        object: DatasetName,
    ) -> Result<(), InvalidDataset> {
        self.dataset_library(package)?.objects.insert(object);
        Ok(())
    }

    pub fn carry_data_set(
        &mut self,
        package: PackageId,
        set: DataSetId,
        objects: Vec<DatasetName>,
    ) -> Result<(), InvalidDataset> {
        let library = self.dataset_library(package)?;
        library.objects.extend(objects.iter().cloned());
        library.sets.insert(set, objects);
        Ok(())
    }

    fn dataset_library(
        &mut self,
        package: PackageId,
    ) -> Result<&mut DatasetLibraryIr, InvalidDataset> {
        match self.packages.get(&package) {
            Some(PackageIr::Linked { .. }) => {
                Ok(self.dataset_libraries.entry(package).or_default())
            }
            _ => Err(InvalidDataset::NotLinked(package)),
        }
    }

    pub fn add_resource(&mut self, resource: ResourceIr) -> ResourceId {
        let id = ResourceId::from_index(self.resources.len());
        self.resources.push(resource);
        id
    }

    pub fn relocate(
        &mut self,
        code: CodeId,
        range: TextRange,
        target: RelocationTarget,
    ) -> Result<(), InvalidRelocation> {
        let code_ir = &self.codes[code.index()];
        code_ir
            .source
            .get(range.start..range.end)
            .ok_or(InvalidRelocation::OutsideCode)?;
        if code_ir
            .occurrences
            .iter()
            .any(|occurrence| occurrence.overlaps(range))
        {
            return Err(InvalidRelocation::Overlap);
        }
        if !self.relocation_carries_artifact(&target) {
            return Err(InvalidRelocation::UncarriedDataset);
        }
        let occurrence = CodeOccurrenceId::from_index(code_ir.occurrences.len());
        self.codes[code.index()].occurrences.push(range);
        self.relocations.push(Relocation {
            site: CodeSite { code, occurrence },
            target,
        });
        Ok(())
    }

    pub fn keep_access(
        &mut self,
        name: QualifiedName,
        target: RelocationTarget,
    ) -> Result<(), InvalidRelocation> {
        if !self.relocation_carries_artifact(&target) {
            return Err(InvalidRelocation::UncarriedDataset);
        }
        self.kept_accesses.insert(name, target);
        Ok(())
    }

    fn relocation_carries_artifact(&self, target: &RelocationTarget) -> bool {
        match target {
            RelocationTarget::Dataset { package, dataset } => self
                .dataset_libraries
                .get(package)
                .is_some_and(|library| library.objects.contains(dataset)),
            RelocationTarget::DataArgument { package } => {
                self.dataset_libraries.contains_key(package)
            }
            _ => true,
        }
    }

    pub fn binding_is_payload(&self, binding: BindingId) -> bool {
        matches!(
            self.bindings[binding.index()].state,
            LinkBindingState::Payload { .. }
        )
    }

    pub fn binding_code(&self, binding: BindingId) -> Option<CodeId> {
        match self.bindings[binding.index()].state {
            LinkBindingState::Source { code, .. } => Some(code),
            _ => None,
        }
    }

    pub fn binding_name(&self, binding: BindingId) -> &str {
        &self.bindings[binding.index()].name
    }

    pub fn binding_namespace(&self, binding: BindingId) -> NamespaceId {
        match &self.bindings[binding.index()].state {
            LinkBindingState::Unbound { namespace }
            | LinkBindingState::Source { namespace, .. }
            | LinkBindingState::Payload { namespace, .. }
            | LinkBindingState::External { namespace, .. } => *namespace,
        }
    }

    pub fn finish(self, root_artifact: RootArtifactIr) -> ProgramIr {
        ProgramIr {
            target: self.target,
            root_package: self.root_package,
            packages: self.packages,
            namespaces: self.namespaces,
            bindings: self.bindings,
            codes: self.codes,
            activations: self.activations,
            s3_registrations: self.s3_registrations,
            resources: self.resources,
            dataset_libraries: self.dataset_libraries,
            payload_bundles: self.payload_bundles,
            relocations: self.relocations,
            kept_accesses: self.kept_accesses,
            root_artifact,
        }
    }
}

#[derive(Debug, Default)]
pub struct ProvenanceIr {
    graph: Graph,
    roots: Vec<NodeId>,
    unidentified_call: Option<UnidentifiedCall>,
    kept_by_unidentified: HashSet<NodeId>,
}

impl ProvenanceIr {
    pub(crate) fn new(
        graph: Graph,
        roots: Vec<NodeId>,
        (unidentified, mut kept_by_unidentified): (HashSet<UnidentifiedCall>, HashSet<NodeId>),
    ) -> Self {
        let (fallback, entries): (Vec<_>, Vec<_>) = roots
            .into_iter()
            .partition(|root| kept_by_unidentified.contains(root));
        let reached = graph.reachable(entries.iter().copied());
        kept_by_unidentified.retain(|root| !reached.contains(root));
        let mut roots = entries;
        roots.extend(fallback.into_iter().filter(|root| !reached.contains(root)));
        let unidentified_call = unidentified.into_iter().min_by_key(|unidentified| {
            let node = &graph.nodes[unidentified.node.0];
            (
                !reached.contains(&unidentified.node),
                node.package.clone(),
                format!("{:?}", node.kind),
                unidentified
                    .call
                    .as_ref()
                    .map(|(callee, span)| (span.start, span.end, callee.clone())),
            )
        });
        Self {
            graph,
            roots,
            unidentified_call,
            kept_by_unidentified,
        }
    }

    pub fn unidentified_call_keeping(&self, root: NodeId) -> Option<&UnidentifiedCall> {
        self.unidentified_call
            .as_ref()
            .filter(|_| self.kept_by_unidentified.contains(&root))
    }

    pub(crate) fn graph(&self) -> &Graph {
        &self.graph
    }

    pub fn nodes(&self) -> &[Node] {
        &self.graph.nodes
    }

    pub fn edges(&self) -> &[Edge] {
        &self.graph.edges
    }

    pub fn roots(&self) -> &[NodeId] {
        &self.roots
    }

    pub fn binding(&self, package: &str, name: &str) -> Option<NodeId> {
        self.graph
            .binding(&PackageName::from(package), &BindingName::from(name))
    }

    pub fn incoming(&self, node: NodeId) -> impl Iterator<Item = &Edge> {
        self.graph.incoming(node)
    }

    pub fn shortest_path(&self, roots: &[NodeId], target: NodeId) -> Option<Vec<&Edge>> {
        self.graph.shortest_path(roots, target)
    }

    pub fn missing_packages(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.graph.missing_packages()
    }
}

fn loads_an_external(loads: &[NamespaceLoad]) -> bool {
    loads
        .iter()
        .any(|load| matches!(load, NamespaceLoad::External(_)))
}
