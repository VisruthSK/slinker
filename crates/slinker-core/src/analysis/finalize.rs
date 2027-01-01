use super::diagnostic::{Cause, Evidence};
use super::dynamic_names::{CreatedName, CreatorOperation, NameCreator};
use super::namespace::NamespaceBuilder;
use super::need::WorkKey;
use super::relocation::{AccessedValue, PendingRelocation};
use super::state::AnalyzerState;
use crate::analysis::Need;
use crate::analysis::NodeId;
use crate::analysis::{Diagnostic, NodeKind, RejectCode};
use crate::ir::CodeIr;
use crate::ir::GenericId;
use crate::ir::NamespaceActivationIr;
use crate::ir::ProvenanceIr;
use crate::ir::ResourceIr;
use crate::ir::{
    BindingId, BindingName, ClosureHome, CodeId, ExportTable, ExternalPackageContract,
    FinalizedNamespace, GenericHome, ImportRecordIr, ImportSlotIr, InvalidDataset,
    InvalidPayloadDependency, InvalidRelocation, LinkedNativeLoadIr, MaterializedRole,
    MaterializedSlot, NamespaceId, ObjectStep, PackageRole as LinkedPackageRole, PayloadDependency,
    ProgramBuilder, ProgramIr, ROOT_ON_LOAD_BINDING, ROOT_RUNTIME_BINDING, RelocationTarget,
    RemovedImportIr, RootArtifactIr, RootDynLibIr, TargetContract,
};
use crate::metadata::{
    Relation, intersect_requirements, optional_relations, required_runtime_relations,
};
use crate::package::BindingOrigin;
use crate::package::PackageImage;
use crate::package::PackageSources;
use crate::package::reachable_environment_labels;
use crate::package::{CodeForm, PackageIdentity};
use crate::package::{EnvironmentLabel, ImportSpec, PackageId, PackageName, PackageProvider};
use crate::profile::{self, Probe};
use crate::source::generated_description;
use crate::syntax::{SourceKey, SourceOrigin, Sources};
use crate::{Error, Result};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::Arc;

#[derive(Debug)]
pub struct LinkIr {
    packages: PackageSources,
    program: ProgramIr,
    provenance: ProvenanceIr,
    blockers: Vec<Diagnostic>,
    sources: Sources,
    consulted: Vec<(PackageName, Option<PackageIdentity>)>,
}

impl<P: PackageProvider> AnalyzerState<P> {
    fn loaded_ref(&self, package: PackageId) -> Result<FrozenPackage> {
        self.frozen(package).ok_or_else(|| {
            Error::Analysis(format!(
                "package `{}` was retained without being loaded",
                self.packages.name(package)
            ))
        })
    }

    fn frozen(&self, package: PackageId) -> Option<FrozenPackage> {
        let loaded = Arc::clone(self.loaded.read().expect("loaded packages").get(&package)?);
        let image = Arc::clone(&loaded.image.read().expect("package image"));
        let namespace = loaded.namespace.lock().clone();
        Some(FrozenPackage { image, namespace })
    }

    pub(super) fn finalize(self) -> Result<LinkIr> {
        self.finalize_syntax_observations();
        let mut eager = HashSet::new();
        let mut pending = vec![self.root];
        while let Some(package) = pending.pop() {
            if !eager.insert(package) || self.packages.is_external(package) {
                continue;
            }
            for import in &self.image(package)?.index.imports {
                let name = match import {
                    ImportSpec::All { package, .. } | ImportSpec::From { package, .. } => package,
                };
                if let Some(package) = self.packages.resolve(name)? {
                    pending.push(package);
                }
            }
        }
        for package in self.encountered.lock().iter().copied() {
            if self.packages.role(package) != LinkedPackageRole::Linked || eager.contains(&package)
            {
                continue;
            }
            let image = self.image(package)?;
            if image.index.lifecycle.on_load {
                let node = self.need_node(&Need::Activation { package });
                self.diagnostic(node, package, None, RejectCode::UnsupportedRootTransformation,
                    "effectful runtime namespace activation has no established original import load boundary", None);
            }
        }
        self.finalize_s4()?;
        self.finalize_external_callers()?;
        self.settle_member_calls()?;
        self.settle_environments()?;
        self.finalize_function_arguments()?;
        self.finalize_private_options();
        self.finalize_process_observations()?;
        let root = self.root;
        let retained = self
            .encountered
            .lock()
            .union(&self.external.lock())
            .copied()
            .collect::<BTreeSet<_>>();
        let (program, issues) = self.finalize_program(&retained)?;
        let node = self.need_node(&Need::Activation { package: root });
        for issue in issues {
            self.diagnostic(
                node,
                root,
                None,
                RejectCode::UnsupportedRootTransformation,
                issue.to_string(),
                None,
            );
        }
        if retained
            .iter()
            .any(|package| self.packages.role(*package) == LinkedPackageRole::Linked)
        {
            let computed_reads =
                std::mem::take(&mut self.reflection.lock().computed_namespace_info_reads);
            for read in computed_reads {
                self.diagnostic(
                    read.node,
                    read.package,
                    Some(&read.binding),
                    RejectCode::DynamicLookup,
                    format!(
                        "reads `.__NAMESPACE__.` field `{}` of a computed namespace, which can be a synthetic Linked namespace that does not reproduce it",
                        read.field
                    ),
                    Some(read.span),
                );
            }
            let pins = self.invocations.lock().violated_pins();
            for pin in pins {
                self.diagnostic(
                    pin.node,
                    pin.package,
                    Some(&pin.callable.binding),
                    RejectCode::DynamicLookup,
                    format!(
                        "system.file() package `{}` defaults to \"{}\" but a caller of `{}` can supply it, naming a Linked package whose installation is removed",
                        pin.formal, pin.value, pin.callable.binding
                    ),
                    Some(pin.span),
                );
            }
            let lookups = std::mem::take(&mut self.relocations.lock().dynamic_resource_lookups);
            for (node, package, span) in lookups {
                self.diagnostic(
                    node,
                    package,
                    None,
                    RejectCode::DynamicLookup,
                    "dynamic system.file() package can name a Linked package whose installation is removed",
                    Some(span),
                );
            }
        }
        profile::scoped(Probe::FinalizeDiagnostics, || {
            self.finalize_s3_dispatch(&retained);
            self.finalize_unresolved_names();
        });
        let consulted = self.packages.consulted();
        let blockers = std::mem::take(&mut *self.diagnostics.lock()).into_sorted();
        let sources = std::mem::take(&mut *self.parses.lock()).into_sources();
        Ok(LinkIr {
            program,
            provenance: ProvenanceIr::new(
                self.graph.into_inner(),
                self.roots.into_inner(),
                self.s3.into_inner().into_unidentified(),
            ),
            blockers,
            sources,
            packages: self.packages.sources(retained),
            consulted,
        })
    }

    fn finalize_program(
        &self,
        retained: &BTreeSet<PackageId>,
    ) -> Result<(ProgramIr, Vec<FinalizationIssue>)> {
        let target = &self.packages.target_environment().target;
        let root = self.root;
        let mut builder = ProgramIr::builder(
            TargetContract {
                r_version: target.r_version.clone(),
                platform: target.os.clone(),
                arch: target.arch.clone(),
            },
            root,
            self.packages.identity(root),
        );
        let mut ordered = retained
            .iter()
            .map(|package| (*package, self.packages.role(*package)))
            .collect::<Vec<_>>();
        ordered.sort_by_cached_key(|(package, _)| self.packages.name(*package));
        let mut issues = Vec::new();
        let contracts = self.finalize_packages(&mut builder, &ordered, retained, &mut issues)?;
        let mut namespaces = profile::scoped(Probe::FinalizeNamespaces, || {
            self.finalize_namespaces(&mut builder, ordered, retained, &mut issues)
        })?;
        let mut dependencies =
            self.attach_imports(&mut builder, retained, &namespaces.ids, &mut issues)?;
        let (root_exports, linked_contents) = profile::scoped(Probe::FinalizeExports, || {
            self.export_contents(retained, &namespaces.ids)
        })?;
        for (owner, dependency) in self
            .activation_time_dependencies(&namespaces.ids)
            .into_iter()
            .chain(self.attach_payload_dependencies(
                &mut builder,
                retained,
                &namespaces.ids,
                &mut issues,
            ))
        {
            if owner != dependency {
                dependencies.entry(owner).or_default().insert(dependency);
            }
        }
        let mut import_order = self.import_load_order(&namespaces.ids, &mut issues)?;
        for (namespace, (exports, removed_bindings)) in activation_order(
            linked_contents,
            &dependencies,
            &import_order.namespaces,
            &mut issues,
        ) {
            builder.add_activation(NamespaceActivationIr {
                namespace,
                external_loads: import_order
                    .external_loads
                    .remove(&namespace)
                    .unwrap_or_default(),
                on_load: namespaces.on_load.get(&namespace).copied(),
                native_loads: namespaces
                    .linked_natives
                    .remove(&namespace)
                    .unwrap_or_default(),
                exports,
                removed_bindings,
            });
        }
        let root_namespace = namespaces.ids[&self.packages.name(root)].namespace;
        let root_on_load = namespaces.on_load.get(&root_namespace).copied();
        if root_on_load.is_some_and(|binding| builder.binding_code(binding).is_none()) {
            issues.push(FinalizationIssue::RootOnLoadNotRelocatable);
        }
        profile::scoped(Probe::FinalizeRelocations, || {
            self.plan_relocations(&mut builder, &namespaces.ids, &mut issues)
        })?;
        let description = self.root_description(&contracts, retained, &mut issues);
        let load = builder.root_load(
            root_namespace,
            import_order
                .external_loads
                .remove(&root_namespace)
                .unwrap_or_default(),
        );
        let program = builder.finish(RootArtifactIr {
            description,
            exports: root_exports,
            dynlibs: namespaces.root_dynlibs,
            on_load: root_on_load,
            load,
        });
        Ok((program, issues))
    }

    fn finalize_packages(
        &self,
        builder: &mut ProgramBuilder,
        ordered: &[(PackageId, LinkedPackageRole)],
        retained: &BTreeSet<PackageId>,
        issues: &mut Vec<FinalizationIssue>,
    ) -> Result<Vec<ExternalPackageContract>> {
        self.block_shared_dependencies(ordered, issues)?;
        let mut contracts = Vec::new();
        let mut declared = self.declared_external_requirements(ordered)?;
        for (package, role) in ordered {
            let identity = self.packages.identity(*package);
            match role {
                LinkedPackageRole::Root => {}
                LinkedPackageRole::Linked => builder.add_linked_package(*package, identity),
                LinkedPackageRole::External => {
                    let contract = self.external_contract(
                        *package,
                        &declared.remove(identity.name.as_str()).unwrap_or_default(),
                        issues,
                    );
                    contracts.push(contract.clone());
                    builder.add_external_package(*package, identity, contract);
                }
            }
        }
        contracts.sort_by(|left, right| left.package.cmp(&right.package));
        let retained_names = self.names_of(retained);
        let mut unreached = self
            .explicit_external_packages
            .iter()
            .filter(|name| !retained_names.contains(*name))
            .collect::<Vec<_>>();
        unreached.sort();
        issues.extend(
            unreached
                .into_iter()
                .map(|name| FinalizationIssue::UnreachedExternal(name.clone())),
        );
        Ok(contracts)
    }

    fn finalize_namespaces(
        &self,
        builder: &mut ProgramBuilder,
        ordered: Vec<(PackageId, LinkedPackageRole)>,
        retained: &BTreeSet<PackageId>,
        issues: &mut Vec<FinalizationIssue>,
    ) -> Result<FinalizedNamespaces> {
        let mut retained_bindings = HashMap::<PackageId, BTreeSet<BindingName>>::new();
        for key in self.work.keys() {
            if let WorkKey::Need(Need::Binding { package, binding }) = key {
                retained_bindings
                    .entry(package)
                    .or_default()
                    .insert(binding);
            }
        }
        let mut namespaces = FinalizedNamespaces::default();
        for (package, role) in ordered {
            let package_name = self.packages.name(package);
            let materialized = match role {
                LinkedPackageRole::Root => MaterializedRole::Root,
                LinkedPackageRole::Linked => MaterializedRole::Linked,
                LinkedPackageRole::External => {
                    let bindings = self
                        .external_bindings
                        .lock()
                        .iter()
                        .filter(|((owner, _), _)| *owner == package)
                        .map(|((_, name), access)| (name.clone(), *access))
                        .collect::<Vec<_>>();
                    let namespace = builder.finish_external_namespace(package, bindings);
                    namespaces.ids.insert(package_name, namespace);
                    continue;
                }
            };
            let FrozenPackage {
                image,
                namespace: namespace_builder,
            } = self.loaded_ref(package)?;
            let namespace_label = EnvironmentLabel::namespace(&package_name);
            let mut names = retained_bindings.remove(&package).unwrap_or_default();
            names.extend(
                namespace_builder
                    .registrations
                    .iter()
                    .map(|registration| registration.method.clone()),
            );
            if materialized == MaterializedRole::Root {
                let imports = self.namespace_imports(package, &image)?;
                for name in [ROOT_RUNTIME_BINDING, ROOT_ON_LOAD_BINDING] {
                    if names.contains(name)
                        || namespace_builder.bindings.contains(name)
                        || !matches!(
                            imports.resolve(name),
                            crate::syntax::NamespaceImportResolution::BaseFallback
                        )
                    {
                        issues.push(FinalizationIssue::ReservedRootName(name.into()));
                    }
                }
            }
            if materialized == MaterializedRole::Linked {
                for name in &names {
                    if self.packages.is_special_to_compiler(name)
                        && image
                            .binding(name)
                            .is_some_and(|binding| binding.origin == BindingOrigin::Sysdata)
                    {
                        issues.push(FinalizationIssue::SysdataHiddenFromCompiler {
                            package: package_name.clone(),
                            name: name.clone(),
                        });
                    }
                }
            }
            let slots = names.into_iter().map(|name| {
                let slot = image
                    .binding(&name)
                    .map_or(MaterializedSlot::Unbound, |binding| {
                        let key = (package, SourceKey::Binding(name.clone()));
                        let parses = self.parses.lock();
                        match (binding.object.definition(), parses.shape(&key)) {
                            (Some(definition), Some(shape))
                                if definition.source.environment == namespace_label
                                    && !binding.object.has_attributes
                                    && !binding.object.source_alters_closure =>
                            {
                                MaterializedSlot::Source(
                                    CodeIr::new(
                                        definition.form,
                                        Arc::clone(&definition.source.source),
                                        shape.clone(),
                                        parses.assigned_value_start(&key),
                                    ),
                                    binding.origin,
                                )
                            }
                            _ => MaterializedSlot::Payload(binding.origin),
                        }
                    });
                (name, slot)
            });
            let namespace = builder.finish_materialized_namespace(package, materialized, slots);
            if image.index.lifecycle.on_load {
                match namespace.bindings.get(".onLoad") {
                    Some(&binding) => {
                        namespaces.on_load.insert(namespace.namespace, binding);
                    }
                    None => issues.push(FinalizationIssue::OnLoadNotRetained(package_name.clone())),
                }
            }
            let mut registrations = namespace_builder
                .optional_registrations
                .iter()
                .map(|registration| {
                    (
                        registration.preceding,
                        GenericId {
                            home: GenericHome::Optional(registration.package.clone()),
                            name: registration.generic.clone(),
                        },
                        &registration.class,
                        &registration.method,
                    )
                })
                .chain(namespace_builder.registrations.iter().enumerate().map(
                    |(position, registration)| {
                        (
                            position,
                            GenericId {
                                home: registration
                                    .generic
                                    .package
                                    .filter(|package| retained.contains(package))
                                    .map_or(GenericHome::Lexical, GenericHome::Program),
                                name: registration.generic.name.clone(),
                            },
                            &registration.class,
                            &registration.method,
                        )
                    },
                ))
                .collect::<Vec<_>>();
            registrations.sort_by_key(|(position, ..)| *position);
            for (_, generic, class, method) in registrations {
                if let Some(&method) = namespace.bindings.get(method.as_str()) {
                    builder.attach_s3_registration(
                        namespace.namespace,
                        generic,
                        class.clone(),
                        method,
                    );
                }
            }
            match materialized {
                MaterializedRole::Root => {
                    namespaces.root_dynlibs = image
                        .index
                        .dynlibs
                        .iter()
                        .map(|native| RootDynLibIr {
                            component: native.name.clone(),
                            registration: native.registration.clone(),
                            symbols: native.symbols.clone(),
                        })
                        .collect();
                }
                MaterializedRole::Linked => {
                    let loads = image
                        .index
                        .dynlibs
                        .iter()
                        .filter_map(|native| {
                            Some(LinkedNativeLoadIr {
                                component: native.name.clone(),
                                alias: native.alias.clone(),
                                library: native.library.path()?.clone(),
                                symbols: native.bindings().collect(),
                            })
                        })
                        .collect::<Vec<_>>();
                    if !loads.is_empty() {
                        builder.add_resource(ResourceIr {
                            package,
                            path: crate::package::ResourcePath::native_libraries(),
                        });
                    }
                    namespaces.linked_natives.insert(namespace.namespace, loads);
                }
            }
            namespaces.ids.insert(package_name, namespace);
        }
        Ok(namespaces)
    }

    fn attach_imports(
        &self,
        builder: &mut ProgramBuilder,
        retained: &BTreeSet<PackageId>,
        namespace_ids: &HashMap<PackageName, FinalizedNamespace>,
        issues: &mut Vec<FinalizationIssue>,
    ) -> Result<HashMap<NamespaceId, BTreeSet<NamespaceId>>> {
        let mut namespace_dependencies = HashMap::<NamespaceId, BTreeSet<NamespaceId>>::new();
        for &package in retained {
            if self.packages.is_external(package) {
                continue;
            }
            let package_name = self.packages.name(package);
            let owner = namespace_ids[&package_name].namespace;
            for import in &self.loaded_ref(package)?.image.index.imports {
                let name = match import {
                    ImportSpec::All { package, .. } | ImportSpec::From { package, .. } => package,
                };
                if let Some(target) = namespace_ids.get(name.as_str()) {
                    namespace_dependencies
                        .entry(owner)
                        .or_default()
                        .insert(target.namespace);
                }
            }
            let table = Arc::clone(&self.namespace_imports.lock()[&package]);
            let (names, records) = match table
                .names()
                .and_then(|names| Ok((names, table.records()?)))
            {
                Ok(resolved) => resolved,
                Err(unknown) => {
                    issues.push(FinalizationIssue::UnknownImportAll {
                        package: package_name,
                        import: unknown.clone(),
                    });
                    continue;
                }
            };
            let imports = names
                .into_iter()
                .map(|(local, imported)| {
                    let bound = match self.packages.resolve(&imported.package)? {
                        Some(package) => {
                            let (package, binding) =
                                self.defining_binding(package, imported.binding.clone())?;
                            namespace_ids
                                .get(&self.packages.name(package))
                                .and_then(|target| target.bindings.get(binding.as_str()))
                        }
                        None => None,
                    };
                    let slot = match bound {
                        Some(&binding) => {
                            namespace_dependencies
                                .entry(owner)
                                .or_default()
                                .insert(builder.binding_namespace(binding));
                            ImportSlotIr::Bound(binding)
                        }
                        None => {
                            let linked =
                                self.packages
                                    .resolve(&imported.package)?
                                    .is_some_and(|package| {
                                        self.packages.role(package) == LinkedPackageRole::Linked
                                    });
                            if !linked {
                                return Ok(None);
                            }
                            ImportSlotIr::Removed(RemovedImportIr {
                                package: imported.package,
                                binding: imported.binding,
                            })
                        }
                    };
                    Ok(Some((local, slot)))
                })
                .filter_map(Result::transpose)
                .collect::<Result<_>>()?;
            let import_records = records
                .into_iter()
                .map(|record| ImportRecordIr {
                    package: record.package,
                    names: record.names.into_iter().collect(),
                })
                .collect();
            builder.set_imports(owner, imports, import_records);
        }
        Ok(namespace_dependencies)
    }

    fn export_contents(
        &self,
        retained: &BTreeSet<PackageId>,
        namespace_ids: &HashMap<PackageName, FinalizedNamespace>,
    ) -> Result<(ExportTable, HashMap<NamespaceId, LinkedActivationContents>)> {
        let mut root_exports = ExportTable::default();
        let mut linked_contents = HashMap::new();
        for &package in retained {
            if self.packages.is_external(package) {
                continue;
            }
            let index = Arc::clone(&self.loaded_ref(package)?.image.index);
            let exports = ExportTable::new(index.exports.values().cloned().collect());
            let finalized = &namespace_ids[&self.packages.name(package)];
            if self.packages.role(package) == LinkedPackageRole::Linked {
                let removed_bindings = index
                    .binding_names
                    .iter()
                    .filter(|name| !finalized.bindings.contains_key(name.as_str()))
                    .cloned()
                    .collect();
                linked_contents.insert(finalized.namespace, (exports, removed_bindings));
            } else {
                root_exports = exports;
            }
        }
        Ok((root_exports, linked_contents))
    }

    fn plan_relocations(
        &self,
        builder: &mut ProgramBuilder,
        namespace_ids: &HashMap<PackageName, FinalizedNamespace>,
        issues: &mut Vec<FinalizationIssue>,
    ) -> Result<()> {
        let emitted_code = |builder: &ProgramBuilder, origin: &SourceOrigin| {
            origin
                .key
                .namespace_binding()
                .and_then(|binding| namespace_ids[origin.package.as_str()].bindings.get(binding))
                .and_then(|binding| builder.binding_code(*binding))
        };
        let mut payload_codes = HashMap::<SourceOrigin, Option<CodeId>>::new();
        let planned = self.relocations.lock().relocations().to_vec();
        for relocation in &planned {
            let origin = &self
                .parses
                .lock()
                .sources()
                .origin(&relocation.source().source)
                .clone();
            let required = matches!(relocation, PendingRelocation::NamespaceAccess { .. })
                || relocation.replaces_observation()
                || relocation.named_namespace().is_some_and(|package| {
                    self.packages.role(package) == LinkedPackageRole::Linked
                });
            if !required
                || payload_codes.contains_key(origin)
                || emitted_code(builder, origin).is_some()
            {
                continue;
            }
            let code = match self.packages.resolve(&origin.package)? {
                Some(package) => self.payload_closure(builder, namespace_ids, origin, package),
                None => None,
            };
            if code.is_none() {
                issues.push(FinalizationIssue::NonRelocatableCode {
                    package: origin.package.clone(),
                    key: origin.key.clone(),
                });
            }
            payload_codes.insert(origin.clone(), code);
        }
        for relocation in &planned {
            let source = relocation.source();
            let origin = &self.parses.lock().sources().origin(&source.source).clone();
            let Some(code) = emitted_code(builder, origin)
                .or_else(|| payload_codes.get(origin).copied().flatten())
            else {
                continue;
            };
            let target = match relocation {
                PendingRelocation::NamespaceAccess { value, .. } => {
                    match self.accessed_target(builder, namespace_ids, value, issues) {
                        Some(target) => target,
                        None => continue,
                    }
                }
                PendingRelocation::ResourceAccess {
                    package, resource, ..
                } => {
                    let resource_id = builder.add_resource(ResourceIr {
                        package: *package,
                        path: resource.clone(),
                    });
                    RelocationTarget::Resource {
                        target: resource_id,
                    }
                }
                PendingRelocation::AbsentResource { .. } => RelocationTarget::AbsentResource,
                PendingRelocation::DroppedOption { .. } => RelocationTarget::DroppedOption,
                PendingRelocation::RenamedOption { .. } => RelocationTarget::RenamedOption,
                PendingRelocation::OptionLookup { names, .. } => RelocationTarget::OptionLookup {
                    names: names.clone(),
                },
                PendingRelocation::RequireNamespace { loaded, .. } => {
                    RelocationTarget::RequireNamespace {
                        result: loaded.is_some(),
                    }
                }
                PendingRelocation::NamespaceLoad {
                    package, operation, ..
                } => RelocationTarget::Namespace {
                    package: *package,
                    operation: *operation,
                },
                PendingRelocation::PackageVersion { version, .. } => {
                    RelocationTarget::PackageVersion {
                        version: version.clone(),
                    }
                }
                PendingRelocation::LoadedQuery { .. } => RelocationTarget::LoadedQuery,
                PendingRelocation::AskedWhileRunning {
                    question, linked, ..
                } => RelocationTarget::AskedWhileRunning {
                    question: *question,
                    linked: linked.clone(),
                },
                PendingRelocation::InstalledQuery { check, .. } => {
                    RelocationTarget::InstalledQuery { check: *check }
                }
                PendingRelocation::NamespaceArgument { package, .. } => {
                    RelocationTarget::NamespaceArgument { package: *package }
                }
                PendingRelocation::NativeSymbol {
                    package,
                    component,
                    symbol,
                    interface,
                    ..
                } => RelocationTarget::NativeSymbol {
                    package: *package,
                    component: component.clone(),
                    symbol: symbol.clone(),
                    interface: *interface,
                },
                PendingRelocation::NativeLibrary {
                    package, component, ..
                } => RelocationTarget::NativeLibrary {
                    package: *package,
                    component: component.clone(),
                },
                PendingRelocation::DataArgument { package, sets, .. } => {
                    let index = Arc::clone(&self.loaded_ref(*package)?.image.index);
                    let data = &index.data;
                    let carried = sets.iter().try_for_each(|set| {
                        let objects = data.set(set).unwrap_or_default().to_vec();
                        builder.carry_data_set(*package, set.clone(), objects)
                    });
                    if let Err(invalid) = carried {
                        issues.push(FinalizationIssue::InvalidDataset(invalid));
                        continue;
                    }
                    RelocationTarget::DataArgument { package: *package }
                }
                PendingRelocation::DescriptionArgument { package, .. } => {
                    RelocationTarget::DescriptionArgument {
                        description: builder.add_resource(ResourceIr {
                            package: *package,
                            path: crate::package::ResourcePath::package_metadata(),
                        }),
                    }
                }
            };
            if let Err(invalid) = builder.relocate(code, source.range(), target) {
                issues.push(FinalizationIssue::InvalidRelocation(invalid));
            }
        }
        for (name, value) in self.relocations.lock().kept_accesses() {
            if let Some(target) = self.accessed_target(builder, namespace_ids, value, issues)
                && let Err(invalid) = builder.keep_access(name.clone(), target)
            {
                issues.push(FinalizationIssue::InvalidRelocation(invalid));
            }
        }
        Ok(())
    }

    fn accessed_target(
        &self,
        builder: &mut ProgramBuilder,
        namespace_ids: &HashMap<PackageName, FinalizedNamespace>,
        value: &AccessedValue,
        issues: &mut Vec<FinalizationIssue>,
    ) -> Option<RelocationTarget> {
        match value {
            AccessedValue::Binding {
                package,
                binding,
                lookup,
            } => namespace_ids
                .get(&self.packages.name(*package))?
                .bindings
                .get(binding.as_str())
                .map(|&target| RelocationTarget::Binding {
                    target,
                    lookup: lookup.clone(),
                }),
            AccessedValue::Dataset { package, dataset } => {
                if let Err(invalid) = builder.carry_dataset(*package, dataset.clone()) {
                    issues.push(FinalizationIssue::InvalidDataset(invalid));
                    return None;
                }
                Some(RelocationTarget::Dataset {
                    package: *package,
                    dataset: dataset.clone(),
                })
            }
        }
    }

    fn payload_closure(
        &self,
        builder: &mut ProgramBuilder,
        namespace_ids: &HashMap<PackageName, FinalizedNamespace>,
        origin: &SourceOrigin,
        package: PackageId,
    ) -> Option<CodeId> {
        let image = self.frozen(package)?.image;
        let (shape, value_start) = {
            let key = (package, origin.key.clone());
            let parses = self.parses.lock();
            (
                parses.shape(&key)?.clone(),
                parses.assigned_value_start(&key),
            )
        };
        let bundle = builder.payload_bundle(namespace_ids[origin.package.as_str()].namespace)?;
        let (home, binding, object) = match &origin.key {
            SourceKey::Binding(name) => {
                let binding = *namespace_ids[origin.package.as_str()]
                    .bindings
                    .get(name.as_str())?;
                if !builder.binding_is_payload(binding) {
                    return None;
                }
                (
                    ClosureHome::Namespace,
                    BindingName::from(name.as_str()),
                    &image.binding(name)?.object,
                )
            }
            SourceKey::Private {
                environment,
                binding,
            } => {
                let (root, steps) = self
                    .payload_environment_paths(
                        builder,
                        &namespace_ids[origin.package.as_str()],
                        &image,
                    )
                    .remove(environment)?;
                (
                    ClosureHome::Reached { root, steps },
                    BindingName::from(binding.as_str()),
                    &image.private_binding(environment, binding)?.object,
                )
            }
            SourceKey::Closure { .. } => return None,
        };
        if object.source_alters_closure {
            return None;
        }
        let closure = object.closure.as_ref()?;
        Some(builder.add_payload_closure(
            bundle,
            home,
            binding,
            CodeIr::new(
                CodeForm::Function,
                Arc::clone(&closure.source),
                shape,
                value_start,
            ),
        ))
    }

    fn attach_payload_dependencies(
        &self,
        builder: &mut ProgramBuilder,
        retained: &BTreeSet<PackageId>,
        namespace_ids: &HashMap<PackageName, FinalizedNamespace>,
        issues: &mut Vec<FinalizationIssue>,
    ) -> Vec<(NamespaceId, NamespaceId)> {
        let mut linked = Vec::new();
        for &package in retained {
            let name = self.packages.name(package);
            let owner = &namespace_ids[&name];
            let (Some(bundle), Some(image)) = (
                builder.payload_bundle(owner.namespace),
                self.frozen(package).map(|frozen| frozen.image),
            ) else {
                continue;
            };
            let payloads = owner
                .bindings
                .iter()
                .filter(|&(_, &binding)| builder.binding_is_payload(binding))
                .map(|(binding, _)| binding.as_str());
            for label in reachable_environment_labels(
                &image,
                payloads
                    .filter_map(|name| image.binding(name))
                    .map(|binding| &binding.object),
            ) {
                let EnvironmentLabel::Namespace(target) = label else {
                    continue;
                };
                if target == "base" {
                    continue;
                }
                let Some(dependency) = namespace_ids.get(target.as_str()) else {
                    issues.push(FinalizationIssue::PayloadOutsideProgram {
                        package: name.clone(),
                        namespace: target.to_string(),
                    });
                    continue;
                };
                match builder.attach_payload_dependency(bundle, dependency.namespace) {
                    Ok(Some(PayloadDependency::Linked(dependency))) => {
                        linked.push((owner.namespace, dependency));
                    }
                    Ok(Some(PayloadDependency::External(_)) | None) => {}
                    Err(InvalidPayloadDependency::RootNamespace) => {
                        issues.push(FinalizationIssue::PayloadRefersToRoot(name.clone()));
                    }
                }
            }
        }
        linked
    }

    fn payload_environment_paths(
        &self,
        builder: &ProgramBuilder,
        namespace: &FinalizedNamespace,
        image: &PackageImage,
    ) -> HashMap<EnvironmentLabel, (BindingName, Vec<ObjectStep>)> {
        let mut queue = VecDeque::new();
        for (name, &binding) in &namespace.bindings {
            if builder.binding_is_payload(binding)
                && let Some(environment) = image
                    .binding(name)
                    .and_then(|binding| binding.object.environment.as_ref())
            {
                queue.push_back((
                    environment.clone(),
                    name.clone(),
                    vec![ObjectStep::Environment],
                ));
            }
        }
        let mut paths = HashMap::new();
        while let Some((environment, root, steps)) = queue.pop_front() {
            let Some(private) = image.private_environment(&environment) else {
                continue;
            };
            if paths.contains_key(&environment) {
                continue;
            }
            let mut parent = steps.clone();
            parent.push(ObjectStep::Parent);
            queue.push_back((private.parent.clone(), root.clone(), parent));
            let mut bindings = private.bindings.iter().collect::<Vec<_>>();
            bindings.sort_by(|left, right| left.0.cmp(right.0));
            for (name, binding) in bindings {
                if let Some(reached) = &binding.object.environment {
                    let mut through = steps.clone();
                    through.extend([ObjectStep::Binding(name.clone()), ObjectStep::Environment]);
                    queue.push_back((reached.clone(), root.clone(), through));
                }
            }
            paths.insert(environment, (root, steps));
        }
        paths
    }

    fn names_of<'a>(
        &self,
        packages: impl IntoIterator<Item = &'a PackageId>,
    ) -> HashSet<PackageName> {
        packages
            .into_iter()
            .map(|package| self.packages.name(*package))
            .collect()
    }

    fn root_description(
        &self,
        contracts: &[ExternalPackageContract],
        retained: &BTreeSet<PackageId>,
        issues: &mut Vec<FinalizationIssue>,
    ) -> Option<Arc<str>> {
        let imports = contracts
            .iter()
            .flat_map(|contract| contract.requirements.iter().cloned())
            .collect::<Vec<_>>();
        let source = self.root_description.as_ref()?;
        let linked = self.names_of(
            retained
                .iter()
                .filter(|package| self.packages.role(**package) == LinkedPackageRole::Linked),
        );
        generated_description(source, |name| linked.contains(name), &imports).map_or_else(
            |problems| {
                issues.extend(problems.into_iter().map(FinalizationIssue::Description));
                None
            },
            |description| Some(Arc::from(description)),
        )
    }

    fn block_shared_dependencies(
        &self,
        ordered: &[(PackageId, LinkedPackageRole)],
        issues: &mut Vec<FinalizationIssue>,
    ) -> Result<()> {
        let linked = ordered
            .iter()
            .filter(|(_, role)| *role == LinkedPackageRole::Linked)
            .map(|(package, _)| *package)
            .collect::<HashSet<_>>();
        if linked.is_empty() {
            return Ok(());
        }
        for (external, role) in ordered {
            if *role != LinkedPackageRole::External {
                continue;
            }
            let mut seen = HashSet::new();
            let mut pending = vec![*external];
            while let Some(package) = pending.pop() {
                if !seen.insert(package) || self.packages.is_platform(package) {
                    continue;
                }
                if linked.contains(&package) {
                    issues.push(FinalizationIssue::SharedDependency {
                        external: self.packages.name(*external),
                        linked: self.packages.name(package),
                    });
                    continue;
                }
                let index = self.packages.index(package)?;
                for relation in required_runtime_relations(&index.description)
                    .map_err(crate::Error::Analysis)?
                {
                    pending.extend(self.packages.resolve(relation.package())?);
                }
            }
        }
        Ok(())
    }

    fn declared_external_requirements(
        &self,
        ordered: &[(PackageId, LinkedPackageRole)],
    ) -> Result<HashMap<PackageName, Vec<Relation>>> {
        let mut declared = HashMap::<PackageName, Vec<Relation>>::new();
        for (package, role) in ordered {
            if *role == LinkedPackageRole::External {
                declared.entry(self.packages.name(*package)).or_default();
            }
        }
        for (package, role) in ordered {
            if *role == LinkedPackageRole::External {
                continue;
            }
            let index = Arc::clone(&self.loaded_ref(*package)?.image.index);
            let description = &index.description;
            let optional = optional_relations(description)
                .map_err(crate::Error::Analysis)?
                .into_iter()
                .filter(|relation| self.explicit_external_packages.contains(relation.package()));
            for relation in required_runtime_relations(description)
                .map_err(crate::Error::Analysis)?
                .into_iter()
                .chain(optional)
            {
                if let Some(requirements) = declared.get_mut(relation.package()) {
                    requirements.push(relation);
                }
            }
        }
        Ok(declared)
    }

    fn external_contract(
        &self,
        package: PackageId,
        declared: &[Relation],
        issues: &mut Vec<FinalizationIssue>,
    ) -> ExternalPackageContract {
        let identity = self.packages.identity(package);
        let platform = self.packages.is_platform(package);
        let requirements = if declared.is_empty() {
            Vec::new()
        } else {
            intersect_requirements(&identity.name, declared).unwrap_or_else(|problem| {
                issues.push(FinalizationIssue::IncompatibleRequirements(problem));
                Vec::new()
            })
        };
        if !platform && declared.is_empty() {
            issues.push(FinalizationIssue::UndeclaredExternal(identity.name.clone()));
        }
        if let Some(unmet) = requirements
            .iter()
            .find(|relation| !relation.requirement().matches(&identity.version))
        {
            issues.push(FinalizationIssue::UnsatisfiedRequirement {
                identity: identity.clone(),
                requirement: unmet.clone(),
            });
        }
        ExternalPackageContract {
            package: identity.name,
            platform,
            requirements,
        }
    }

    fn import_load_order(
        &self,
        namespaces: &HashMap<PackageName, FinalizedNamespace>,
        issues: &mut Vec<FinalizationIssue>,
    ) -> Result<ImportOrder> {
        fn visit<P: PackageProvider>(
            state: &AnalyzerState<P>,
            package: PackageId,
            namespaces: &HashMap<PackageName, FinalizedNamespace>,
            seen: &mut HashSet<PackageId>,
            pending: &mut Vec<PackageId>,
            order: &mut ImportOrder,
        ) -> Result<()> {
            if state.packages.is_external(package) {
                if !pending.contains(&package) {
                    pending.push(package);
                }
                return Ok(());
            }
            if !seen.insert(package) {
                return Ok(());
            }
            for import in &state.loaded_ref(package)?.image.index.imports {
                let name = match import {
                    ImportSpec::All { package, .. } | ImportSpec::From { package, .. } => package,
                };
                if let Some(target) = state.packages.resolve(name)? {
                    visit(state, target, namespaces, seen, pending, order)?;
                }
            }
            let namespace = namespaces[&state.packages.name(package)].namespace;
            order.namespaces.push(namespace);
            order
                .external_loads
                .insert(namespace, std::mem::take(pending));
            Ok(())
        }
        let mut order = ImportOrder::default();
        let mut seen = HashSet::new();
        visit(
            self,
            self.root,
            namespaces,
            &mut seen,
            &mut Vec::new(),
            &mut order,
        )?;
        self.block_delayed_external_loads(&seen, &order, issues)?;
        Ok(order)
    }

    fn block_delayed_external_loads(
        &self,
        loaded_with_the_root: &HashSet<PackageId>,
        order: &ImportOrder,
        issues: &mut Vec<FinalizationIssue>,
    ) -> Result<()> {
        let encountered = self
            .encountered
            .lock()
            .iter()
            .copied()
            .collect::<BTreeSet<_>>();
        for package in encountered {
            if self.packages.role(package) != LinkedPackageRole::Linked
                || loaded_with_the_root.contains(&package)
            {
                continue;
            }
            let image = self.image(package)?;
            let imported = image
                .index
                .imports
                .iter()
                .filter_map(|import| match import {
                    ImportSpec::All { package, .. } | ImportSpec::From { package, .. } => {
                        self.packages.resolve(package).transpose()
                    }
                })
                .collect::<Result<BTreeSet<_>>>()?;
            for external in imported {
                let is_loaded = self.packages.is_platform(external)
                    || order
                        .external_loads
                        .values()
                        .any(|loads| loads.contains(&external))
                    || self
                        .external_bindings
                        .lock()
                        .keys()
                        .any(|(reached, _)| *reached == external);
                if self.packages.is_external(external) && !is_loaded {
                    issues.push(FinalizationIssue::DelayedExternalLoad {
                        package: self.packages.name(package),
                        import: self.packages.name(external),
                    });
                }
            }
        }
        Ok(())
    }

    fn settle_member_calls(&self) -> Result<()> {
        if !self.dependencies.lock().has_member_calls() {
            return Ok(());
        }
        let mut methods = HashSet::new();
        let mut packages = self
            .encountered
            .lock()
            .union(&self.external.lock())
            .copied()
            .collect::<BTreeSet<_>>();
        for name in ["graphics", "grDevices", "methods", "stats", "utils"] {
            packages.extend(self.packages.resolve(name)?);
        }
        packages.retain(|package| self.packages.name(*package) != "base");
        for package in packages {
            let index = self.packages.index(package)?;
            methods.extend(index.binding_names.iter().cloned());
            methods.extend(index.s3.iter().map(|registration| {
                BindingName::from(format!(
                    "{}.{}",
                    registration.generic.name, registration.class
                ))
            }));
        }
        let dynamic_names = self.dynamic_names.lock();
        self.dependencies.lock().settle_member_calls(|method| {
            methods.contains(method)
                || self.packages.is_base_binding(method)
                || dynamic_names.can_create(method)
        });
        Ok(())
    }

    fn finalize_process_observations(&self) -> Result<()> {
        let observations = std::mem::take(&mut self.reflection.lock().process_observations);
        if observations.is_empty() {
            return Ok(());
        }
        let outside = self.outside_methods()?;
        let at_load = {
            let graph = self.graph.lock();
            let dependencies = self.dependencies.lock();
            let mut packages = HashMap::new();
            for node in &graph.nodes {
                if !packages.contains_key(&node.package)
                    && let Some(package) = self.packages.resolve(&node.package)?
                {
                    packages.insert(node.package.clone(), package);
                }
            }
            let hooks = graph
                .nodes
                .iter()
                .filter(|node| {
                    matches!(node.kind, NodeKind::Lifecycle { .. })
                        && packages.get(&node.package).is_some_and(|package| {
                            self.packages.role(*package) == LinkedPackageRole::Linked
                        })
                })
                .map(|node| node.id)
                .collect::<Vec<_>>();
            let binding_of = |id: NodeId| {
                let node = &graph.nodes[id.0];
                let NodeKind::Binding { name } = &node.kind else {
                    return None;
                };
                Some((*packages.get(&node.package)?, name.clone()))
            };
            let reach = dependencies
                .load_reach(&hooks, binding_of, |sources| outside.classes_from(sources));
            let label = |id: NodeId| {
                let node = &graph.nodes[id.0];
                (node.package.clone(), node.kind.load_label())
            };
            #[cfg(feature = "profile")]
            if let Some(path) = std::env::var_os("SLINKER_LOAD_GRAPH") {
                let document = dependencies.load_graph(
                    &hooks,
                    &reach,
                    |id| {
                        let (package, name) = label(id);
                        format!("{package}::{name}")
                    },
                    binding_of,
                    |sources| outside.classes_from(sources),
                    observations.iter().map(|observation| {
                        (
                            observation.node,
                            observation.operation.clone(),
                            observation.span.clone(),
                        )
                    }),
                );
                std::fs::write(path, document.to_string()).expect("write the load graph");
            }
            let at_load = observations
                .into_iter()
                .filter(|observation| {
                    dependencies.runs_at_load(&reach, observation.node, &observation.span)
                })
                .collect::<Vec<_>>();
            let reached_from = if at_load.is_empty() {
                HashMap::new()
            } else {
                dependencies.load_chains(&reach, label)
            };
            at_load
                .into_iter()
                .map(|observation| {
                    let mut chain = vec![label(observation.node).1];
                    let mut node = observation.node;
                    while let Some(from) = reached_from.get(&node) {
                        chain.push(label(*from).1);
                        node = *from;
                    }
                    chain.reverse();
                    chain.dedup();
                    (observation, chain.join(" > "))
                })
                .collect::<Vec<_>>()
        };
        for (observation, chain) in at_load {
            self.diagnostic(
                observation.node,
                observation.package,
                Some(&observation.binding),
                RejectCode::UnsupportedRootTransformation,
                format!(
                    "Linked load hook runs `{}`, whose effect on the R session slinker does not reproduce, through {chain}{}",
                    observation.operation,
                    if &*observation.operation == "options" {
                        "; `--private-option PKG::OPTION` accepts a statement that sets one option"
                    } else {
                        ""
                    }
                ),
                Some(observation.span),
            );
        }
        Ok(())
    }

    fn activation_time_dependencies(
        &self,
        namespace_ids: &HashMap<PackageName, FinalizedNamespace>,
    ) -> Vec<(NamespaceId, NamespaceId)> {
        let mut dependencies = Vec::new();
        let graph = self.graph.lock();
        let dependencies_of = self.dependencies.lock();
        for start in graph.nodes.iter().filter(|node| {
            matches!(
                node.kind,
                NodeKind::Lifecycle { .. } | NodeKind::S3Registration { .. }
            )
        }) {
            let Some(owner) = namespace_ids.get(&start.package) else {
                continue;
            };
            let mut seen = HashSet::new();
            let mut stack = vec![start.id];
            while let Some(node) = stack.pop() {
                if !seen.insert(node) {
                    continue;
                }
                for next in dependencies_of.successors(node) {
                    let target = &graph.nodes[next.0];
                    if target.package == start.package {
                        stack.push(next);
                    } else if let Some(dependency) = namespace_ids.get(&target.package) {
                        dependencies.push((owner.namespace, dependency.namespace));
                    }
                }
            }
        }
        dependencies
    }

    fn finalize_s3_dispatch(&self, retained: &BTreeSet<PackageId>) {
        let mut open_registrations = Vec::new();
        for &package in retained {
            if !self.s3.lock().has_generics()
                || self.packages.role(package) != LinkedPackageRole::External
                || self.packages.is_platform(package)
            {
                continue;
            }
            match self.packages.index(package) {
                Ok(index) => {
                    for registration in &index.s3 {
                        let reaching = self
                            .s3
                            .lock()
                            .generics_reaching(&registration.class)
                            .cloned()
                            .collect::<Vec<_>>();
                        open_registrations.extend(reaching.into_iter().filter_map(|key| {
                            let owner_matches =
                                registration.generic.package.as_deref().is_none_or(|owner| {
                                    owner == self.packages.name(key.package).as_str()
                                });
                            (key.name == registration.generic.name && owner_matches)
                                .then_some((package, key))
                        }));
                    }
                }
                Err(error) => {
                    let node = self.need_node(&Need::Activation { package });
                    self.diagnostic(
                        node,
                        package,
                        None,
                        RejectCode::ObjectSystem,
                        format!("cannot read External S3 registrations: {error}"),
                        None,
                    );
                }
            }
        }
        for (external, generic) in open_registrations {
            let message = format!(
                "External package `{}` registers S3 methods for `{}`, so its method set is open",
                self.packages.name(external),
                generic.name
            );
            for (node, package, span) in self.s3.lock().sites(&generic).to_vec() {
                self.diagnostic(
                    node,
                    package,
                    None,
                    RejectCode::ObjectSystem,
                    message.clone(),
                    span,
                );
            }
        }
        let next_method_calls = self.s3.lock().take_next_method_calls();
        for (node, package, binding, span) in next_method_calls {
            let registered = self.frozen(package).is_some_and(|frozen| {
                frozen
                    .namespace
                    .registrations
                    .iter()
                    .any(|registration| registration.method == binding)
            });
            if !registered && !self.s3.lock().is_closed_method(package, &binding) {
                self.diagnostic(
                    node,
                    package,
                    Some(&binding),
                    RejectCode::ObjectSystem,
                    "NextMethod is not inside a registered method or a method of a closed S3 generic",
                    Some(span),
                );
            }
        }
    }

    fn finalize_unresolved_names(&self) {
        let analyzed = self
            .encountered
            .lock()
            .iter()
            .copied()
            .filter(|package| !self.packages.is_external(*package))
            .collect::<BTreeSet<_>>();
        let unknown_registrations = analyzed
            .into_iter()
            .filter_map(|package| self.frozen(package).map(|frozen| (package, frozen.image)))
            .flat_map(|(package, image)| {
                image
                    .index
                    .dynlibs
                    .iter()
                    .filter(|native| {
                        native.registration.is_some() && native.library.routines().is_none()
                    })
                    .map(|native| (package, native.name.clone()))
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        for (package, component) in unknown_registrations {
            let node = self.need_node(&Need::Activation { package });
            self.dynamic_names.lock().observe_creator(NameCreator {
                node,
                package,
                binding: BindingName::from(component.as_str()),
                operation: CreatorOperation::DynLibRegistration,
                name: CreatedName::Any,
            });
        }
        let packages = &self.packages;
        let graph = self.graph.lock();
        let owner_rank = |creator: &NameCreator| {
            let node = &graph.nodes[creator.node.0];
            super::export::semantic_node_id(node)
        };
        let creatable = self
            .dynamic_names
            .lock()
            .creatable(|creator| {
                (
                    packages.name(creator.package),
                    creator.binding.clone(),
                    creator.operation,
                    creator.created_name().cloned(),
                    owner_rank(creator),
                )
            })
            .map(|(unresolved, creator)| {
                (
                    creator.clone(),
                    Evidence {
                        package: self.packages.name(unresolved.package),
                        binding: unresolved.binding.clone(),
                        span: Some(unresolved.span.clone()),
                        detail: format!("`{}` is bound nowhere", unresolved.name),
                    },
                )
            })
            .collect::<Vec<_>>();
        drop(graph);
        for (creator, evidence) in creatable {
            let package = self.packages.name(creator.package);
            let primary = Diagnostic {
                package: package.clone(),
                binding: Some(creator.binding.clone()),
                code: RejectCode::UnresolvedBinding,
                message: match creator.created_name() {
                    Some(created) => format!(
                        "`{}` in `{package}::{}` can bind `{created}` at run time, so a free name bound nowhere may be created by it",
                        creator.operation, creator.binding
                    ),
                    None => format!(
                        "`{}` in `{package}::{}` can bind any name at run time, so free names bound nowhere may be created by it",
                        creator.operation, creator.binding
                    ),
                },
                span: None,
                node: creator.node,
                evidence: Vec::new(),
            };
            let cause = Cause::NameCreator {
                package: creator.package,
                created: creator.created_name().cloned(),
                operation: creator.operation,
                binding: creator.binding,
            };
            self.diagnostics
                .lock()
                .record_derived(cause, primary, evidence);
        }
    }

    fn finalize_syntax_observations(&self) {
        let observations = self.relocations.lock().observations_of_rewritten_syntax();
        for observation in observations {
            self.diagnostic(
                observation.node,
                observation.package,
                None,
                RejectCode::SyntaxObservation,
                format!(
                    "{} can observe syntax changed by a planned rewrite",
                    observation.callee
                ),
                Some(observation.span),
            );
        }
    }
}

impl LinkIr {
    pub fn program(&self) -> &ProgramIr {
        &self.program
    }

    pub fn provenance(&self) -> &ProvenanceIr {
        &self.provenance
    }

    pub fn blockers(&self) -> &[Diagnostic] {
        &self.blockers
    }

    pub fn package_sources(&self) -> &PackageSources {
        &self.packages
    }

    pub fn sources(&self) -> &Sources {
        &self.sources
    }

    pub fn consulted(&self) -> &[(PackageName, Option<PackageIdentity>)] {
        &self.consulted
    }
}

#[derive(Debug)]
pub(super) enum FinalizationIssue {
    ReservedRootName(BindingName),
    UnreachedExternal(PackageName),
    OnLoadNotRetained(PackageName),
    CyclicLinkedImports,
    DelayedExternalLoad {
        package: PackageName,
        import: PackageName,
    },
    SharedDependency {
        external: PackageName,
        linked: PackageName,
    },
    RootOnLoadNotRelocatable,
    NonRelocatableCode {
        package: PackageName,
        key: SourceKey,
    },
    IncompatibleRequirements(String),
    UndeclaredExternal(PackageName),
    UnsatisfiedRequirement {
        identity: PackageIdentity,
        requirement: Relation,
    },
    InvalidRelocation(InvalidRelocation),
    InvalidDataset(InvalidDataset),
    Description(String),
    PayloadOutsideProgram {
        package: PackageName,
        namespace: String,
    },
    PayloadRefersToRoot(PackageName),
    SysdataHiddenFromCompiler {
        package: PackageName,
        name: BindingName,
    },
    UnknownImportAll {
        package: PackageName,
        import: PackageName,
    },
}

impl std::fmt::Display for FinalizationIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ReservedRootName(name) => write!(f, "Root name `{name}` collides with generated runtime support"),
            Self::UnreachedExternal(name) => write!(
                f,
                "`--external {name}` names a package the retained program never reaches"
            ),
            Self::OnLoadNotRetained(package) => write!(
                f,
                "`{package}::.onLoad` runs when the namespace loads but is not retained"
            ),
            Self::CyclicLinkedImports => f.write_str(
                "Linked namespaces import each other or refer to each other's namespace from payloads cyclically, which R cannot load",
            ),
            Self::DelayedExternalLoad { package, import } => write!(
                f,
                "Linked `{package}` is reached only through `{package}::`, and it imports External `{import}`, which nothing reaches, so `{import}` would not load when `{package}` first does"
            ),
            Self::SharedDependency { external, linked } => write!(
                f,
                "External `{external}` depends on Linked `{linked}`, so the two would use separate copies of it; keep it with `--external {linked}`"
            ),
            Self::PayloadOutsideProgram { package, namespace } => write!(
                f,
                "payload bindings of `{package}` refer to namespace `{namespace}`, which the retained program does not contain"
            ),
            Self::PayloadRefersToRoot(package) => write!(
                f,
                "payload bindings of Linked `{package}` refer to the Root namespace, which activates after them"
            ),

            Self::SysdataHiddenFromCompiler { package, name } => write!(
                f,
                "`{package}` keeps `{name}` in R/sysdata.rda, and R compiles the package's functions with its own `{name}` before loading it"
            ),
            Self::UnknownImportAll { package, import } => write!(
                f,
                "`{package}` imports every export of `{import}`, whose exports are unknown, so its imports environment cannot be reproduced"
            ),
            Self::RootOnLoadNotRelocatable => f.write_str(
                "the Root `.onLoad` is not relocatable source, so the generated wrapper cannot call it",
            ),
            Self::NonRelocatableCode { package, key } => write!(
                f,
                "`{package}::{key}` needs a code relocation but is not emitted as relocatable source"
            ),
            Self::IncompatibleRequirements(problem) | Self::Description(problem) => {
                f.write_str(problem)
            }
            Self::UndeclaredExternal(package) => write!(
                f,
                "External package `{package}` has no declared DESCRIPTION requirement in the retained program"
            ),
            Self::InvalidRelocation(invalid) => invalid.fmt(f),
            Self::InvalidDataset(InvalidDataset::NotLinked(_)) => {
                f.write_str("a dataset can be carried only for a Linked package")
            }
            Self::UnsatisfiedRequirement {
                identity,
                requirement,
            } => write!(f, "analyzed {identity} does not satisfy `{requirement}`"),
        }
    }
}

type LinkedActivationContents = (ExportTable, Vec<BindingName>);

#[derive(Default)]
struct FinalizedNamespaces {
    ids: HashMap<PackageName, FinalizedNamespace>,
    on_load: HashMap<NamespaceId, BindingId>,
    root_dynlibs: Vec<RootDynLibIr>,
    linked_natives: HashMap<NamespaceId, Vec<LinkedNativeLoadIr>>,
}

#[derive(Default)]
struct ImportOrder {
    namespaces: Vec<NamespaceId>,
    external_loads: HashMap<NamespaceId, Vec<PackageId>>,
}

fn activation_order<C>(
    linked: HashMap<NamespaceId, C>,
    dependencies: &HashMap<NamespaceId, BTreeSet<NamespaceId>>,
    preferred: &[NamespaceId],
    issues: &mut Vec<FinalizationIssue>,
) -> Vec<(NamespaceId, C)> {
    let mut remaining = linked.into_iter().collect::<Vec<_>>();
    remaining.sort_unstable_by_key(|(namespace, _)| {
        (
            preferred
                .iter()
                .position(|candidate| candidate == namespace)
                .unwrap_or(usize::MAX),
            *namespace,
        )
    });
    let mut order = Vec::with_capacity(remaining.len());
    while !remaining.is_empty() {
        let next = remaining
            .iter()
            .position(|(namespace, _)| {
                dependencies.get(namespace).is_none_or(|dependencies| {
                    dependencies.iter().all(|dependency| {
                        remaining.iter().all(|(waiting, _)| waiting != dependency)
                    })
                })
            })
            .unwrap_or_else(|| {
                issues.push(FinalizationIssue::CyclicLinkedImports);
                0
            });
        order.push(remaining.remove(next));
    }
    order
}

pub(super) struct FrozenPackage {
    pub(super) image: Arc<PackageImage>,
    pub(super) namespace: NamespaceBuilder,
}
