use super::load_classes::ClassSource;
use super::namespace::OptionalRegistration;
use super::resolution::{BindingTarget, Resolution};
use super::s4::ClassUse;
use super::state::AnalyzerState;
use crate::Result;
use crate::analysis::{
    EdgeKind, GenericId, LifecycleHook, Need, NodeId, RejectCode, S3Id, UnidentifiedCall,
};
use crate::ir::ExternalBindingAccess;
use crate::package::{
    BindingName, ComponentName, DatasetName, ImportSpec, NativeLibrary, NativeRoutineSummary,
    NativeSafety, PackageId, PackageProvider, ResourcePath, S3Registration,
};
use std::sync::Arc;

impl<P: PackageProvider> AnalyzerState<P> {
    pub(super) fn process_activation(&self, id: PackageId) -> Result<()> {
        if self.packages.is_external(id) {
            self.external.lock().insert(id);
            return Ok(());
        }
        let image = self.image(id)?;
        let index = Arc::clone(&image.index);
        let node = self.need_node(&Need::Activation { package: id });

        for import in &index.imports {
            let name = match import {
                ImportSpec::All { package, .. } | ImportSpec::From { package, .. } => package,
            };
            match self.packages.resolve(name)? {
                Some(package) => self.require(
                    node,
                    Need::Activation { package },
                    EdgeKind::Import,
                    format!("effective import loads `{name}`"),
                ),
                None => self.record_missing_package(
                    node,
                    id,
                    name,
                    EdgeKind::Import,
                    format!("effective import requires `{name}`"),
                    None,
                ),
            }
        }

        for registration in &index.s3 {
            if let Some(package_name) = registration.generic.package.as_deref()
                && self.package_is_suggested_only(id, package_name)?
                && !self.optional_package_selected(package_name)
            {
                let package = self.loaded(id)?;
                let mut namespace = package.namespace.lock();
                let preceding = namespace.registrations.len();
                namespace.optional_registrations.push(OptionalRegistration {
                    preceding,
                    package: package_name.into(),
                    generic: registration.generic.name.clone(),
                    class: registration.class.clone(),
                    method: registration.method.clone(),
                });
                drop(namespace);
                let method = Need::Binding {
                    package: id,
                    binding: registration.method.clone(),
                };
                self.register_method(node, &method, registration);
                self.require(
                    node,
                    method,
                    EdgeKind::S3Registration,
                    format!(
                        "loading optional `{package_name}` registers {}/{}",
                        registration.generic, registration.class
                    ),
                );
                continue;
            }
            let generic_package = match registration.generic.package.as_deref() {
                Some(name) => match self.packages.resolve(name)? {
                    Some(id) => Some(id),
                    None => {
                        self.record_missing_package(
                            node,
                            id,
                            name,
                            EdgeKind::S3Registration,
                            format!(
                                "S3 registration requires generic `{}`",
                                registration.generic
                            ),
                            None,
                        );
                        continue;
                    }
                },
                None => None,
            };
            let registration_id = S3Id {
                generic: GenericId {
                    package: generic_package,
                    name: registration.generic.name.clone(),
                },
                class: registration.class.clone(),
                method: registration.method.clone(),
            };
            self.loaded(id)?
                .namespace
                .lock()
                .registrations
                .push(registration_id.clone());
            let method = Need::S3Registration {
                package: id,
                registration: registration_id,
            };
            self.register_method(node, &method, registration);
            self.require(
                node,
                method,
                EdgeKind::S3Registration,
                format!(
                    "namespace activation registers {}/{}",
                    registration.generic, registration.class
                ),
            );
        }

        self.retain_s3_methods_on_activation(id)?;

        for native in &index.dynlibs {
            self.require(
                node,
                Need::Native {
                    package: id,
                    component: native.name.clone(),
                },
                EdgeKind::Native,
                format!("effective useDynLib requires {}", native.name),
            );
        }
        if index.lifecycle.on_load {
            self.require(
                node,
                Need::Lifecycle {
                    package: id,
                    hook: LifecycleHook::OnLoad,
                },
                EdgeKind::Lifecycle,
                "namespace activation requires .onLoad",
            );
        }
        Ok(())
    }

    fn register_method(&self, activation: NodeId, method: &Need, registration: &S3Registration) {
        if self.is_root(method.package()) {
            return;
        }
        let node = self.need_node(method);
        self.dependencies.lock().register_method(
            activation,
            node,
            &registration.generic.name,
            &registration.class,
        );
    }

    pub(super) fn process_resource(&self, id: PackageId, resource: &ResourcePath) -> Result<()> {
        if self.packages.is_external(id) {
            self.external.lock().insert(id);
            return Ok(());
        }
        self.image(id)?;
        self.packages.resource_exists(id, resource)?;
        Ok(())
    }

    pub(super) fn process_dataset(&self, id: PackageId, dataset: &DatasetName) -> Result<()> {
        if self.packages.is_external(id) {
            self.external.lock().insert(id);
            return Ok(());
        }
        let image = self.image(id)?;
        let node = self.need_node(&Need::Dataset {
            package: id,
            dataset: dataset.clone(),
        });
        self.dependencies.lock().create_class(
            node,
            ClassSource::Unknown(dataset.as_str().into()),
            None,
        );
        if !image.index.data.defines(dataset) {
            self.diagnostic(
                node,
                id,
                None,
                RejectCode::UnresolvedBinding,
                format!("dataset `{dataset}` is absent from installed image"),
                None,
            );
            return Ok(());
        }
        for issue in self.packages.inspect_dataset(id, dataset)? {
            self.diagnostic(
                node,
                id,
                None,
                RejectCode::UnsupportedObject,
                format!(
                    "dataset `{dataset}` {}: {} ({})",
                    issue.path, issue.kind, issue.detail
                ),
                None,
            );
        }
        Ok(())
    }

    pub(super) fn process_s3(&self, id: PackageId, registration: &S3Id) -> Result<()> {
        let node = self.need_node(&Need::S3Registration {
            package: id,
            registration: registration.clone(),
        });
        if let Some(generic_package) = &registration.generic.package {
            self.require(
                node,
                Need::Activation {
                    package: *generic_package,
                },
                EdgeKind::S3Registration,
                format!(
                    "S3 generic `{}` requires its namespace",
                    self.generic_label(&registration.generic)
                ),
            );
        }
        self.require(
            node,
            Need::Binding {
                package: id,
                binding: registration.method.clone(),
            },
            EdgeKind::S3Registration,
            format!(
                "runtime dispatch can reach registered method `{}`",
                registration.method
            ),
        );
        if registration.generic.package.is_none() {
            let image = self.image(id)?;
            let reason = format!(
                "registering `{}` looks up its generic in the namespace",
                registration.method
            );
            match self.resolve_name(id, &image, &registration.generic.name)? {
                Resolution::Static(
                    BindingTarget::Namespace { package, binding }
                    | BindingTarget::Imported { package, binding },
                ) => {
                    if package != id {
                        self.require(
                            node,
                            Need::Activation { package },
                            EdgeKind::S3Registration,
                            reason.clone(),
                        );
                    }
                    self.require(
                        node,
                        Need::Binding { package, binding },
                        EdgeKind::S3Registration,
                        reason,
                    );
                }
                Resolution::Static(BindingTarget::External { package, binding }) => {
                    let external = self.external_binding(
                        package,
                        &binding,
                        ExternalBindingAccess::Exported,
                        None,
                    );
                    self.depend(node, external, EdgeKind::S3Registration, reason, None);
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn retain_native_callback(
        &self,
        node: NodeId,
        id: PackageId,
        component: &ComponentName,
        callback: &BindingName,
    ) -> Result<()> {
        let reason = format!("native component `{component}` calls R binding `{callback}`");
        let image = self.image(id)?;
        let (package, binding) = match self.resolve_name(id, &image, callback)? {
            Resolution::Static(BindingTarget::Metadata { .. } | BindingTarget::Native { .. }) => {
                return Ok(());
            }
            Resolution::Static(BindingTarget::External { package, binding }) => {
                self.observe_external_class_use(
                    package,
                    ClassUse {
                        node: node,
                        package: id,
                        binding: None,
                        function: Some(binding.clone()),
                        span: None,
                    },
                );
                let external =
                    self.external_binding(package, &binding, ExternalBindingAccess::Exported, None);
                self.depend(node, external, EdgeKind::Callback, reason, None);
                return Ok(());
            }
            Resolution::Static(BindingTarget::Imported { package, binding }) => {
                self.require(
                    node,
                    Need::Activation { package },
                    EdgeKind::Callback,
                    reason.clone(),
                );
                (package, binding)
            }
            _ => (id, callback.clone()),
        };
        self.require(
            node,
            Need::Binding { package, binding },
            EdgeKind::Callback,
            reason,
        );
        Ok(())
    }

    pub(super) fn process_native(&self, id: PackageId, component: &ComponentName) -> Result<()> {
        if self.packages.is_external(id) {
            self.external.lock().insert(id);
            return Ok(());
        }
        let index = self.packages.index(id)?;
        let node = self.need_node(&Need::Native {
            package: id,
            component: component.clone(),
        });
        if let Some(native) = index
            .dynlibs
            .iter()
            .find(|native| *component == native.name)
        {
            if let NativeLibrary::Unloadable { error, .. } = &native.library {
                self.diagnostic(
                    node,
                    id,
                    None,
                    RejectCode::NativeLoadFailure,
                    format!("native component `{component}` failed to load in the worker, so its registered routines are unknown: {error}"),
                    None,
                );
            }
            if !self.is_root(id) {
                match native.library.path() {
                    Some(_) => self.require(
                        node,
                        Need::Resource {
                            package: id,
                            resource: crate::package::ResourcePath::native_libraries(),
                        },
                        EdgeKind::Native,
                        format!("native component `{component}` ships its installed native directory"),
                    ),
                    None => self.diagnostic(
                        node,
                        id,
                        None,
                        RejectCode::MissingResource,
                        format!("native component `{component}` has no compiled library in the installed image"),
                        None,
                    ),
                }
            }

            match &native.safety {
                NativeSafety::Unproven(obstacles) => {
                    let identity = self.packages.identity(id);
                    let audit = match self.packages.native_source_fingerprint(id) {
                        Some(source) => {
                            let target = &self.packages.target_environment().target;
                            format!(
                                "source_fingerprint `{source}` target R `{}` OS `{}` arch `{}`",
                                target.r_version, target.os, target.arch
                            )
                        }
                        None => format!("image `{}`", identity.image_fingerprint),
                    };
                    let reasons = obstacles
                        .iter()
                        .map(|obstacle| format!("; {obstacle}"))
                        .collect::<String>();
                    let message = format!(
                        "native component `{component}` has unanalyzed C-to-R callbacks{reasons}; an audited SLINKER_NATIVE_SUMMARIES entry for package `{}` version `{}` {audit} makes it analyzable",
                        identity.name, identity.version
                    );
                    self.diagnostic(
                        node,
                        id,
                        None,
                        RejectCode::UnknownNativeEffects,
                        message,
                        None,
                    );
                }
                NativeSafety::Safe(facts) => {
                    if facts.may_run_r() {
                        self.open_dispatch(UnidentifiedCall { node, call: None });
                    }
                    for callback in &facts.callbacks {
                        self.retain_native_callback(node, id, component, callback)?;
                    }
                }
                NativeSafety::Summarized(routines) => {
                    if routines.iter().any(NativeRoutineSummary::may_run_r) {
                        self.open_dispatch(UnidentifiedCall { node, call: None });
                    }
                }
                NativeSafety::Unsupported(issues) => self.diagnostic(
                    node,
                    id,
                    None,
                    RejectCode::UnknownNativeEffects,
                    format!(
                        "native component `{component}` has unsupported runtime effects: {}",
                        issues.join("; ")
                    ),
                    None,
                ),
            }
        } else {
            self.diagnostic(
                node,
                id,
                None,
                RejectCode::UnknownNativeLookup,
                format!("effective namespace metadata has no native component `{component}`"),
                None,
            );
        }
        Ok(())
    }

    pub(super) fn process_lifecycle(&self, id: PackageId, hook: LifecycleHook) {
        let node = self.need_node(&Need::Lifecycle { package: id, hook });
        self.require(
            node,
            Need::Binding {
                package: id,
                binding: hook.binding(),
            },
            EdgeKind::Lifecycle,
            format!("lifecycle hook `{hook}` must be retained"),
        );
    }
}
