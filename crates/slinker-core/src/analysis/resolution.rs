use super::dynamic_names::UnresolvedName;
use super::s4::FunctionUse;
use super::state::AnalyzerState;
use crate::Result;
use crate::analysis::{EdgeKind, Need, NodeId, NodeKind, RejectCode};
use crate::ir::ExternalBindingAccess;
use crate::package::{
    BindingName, ComponentName, EnvironmentLabel, ImportSpec, NativeComponent, PackageId,
    PackageImage, PackageName, PackageProvider,
};
use crate::profile::{self, Probe};
use crate::syntax::{
    NamespaceImportResolution, NamespaceImports, OakParseContext, SharedNames, SourceKey, Span,
};
use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Resolution {
    Static(BindingTarget),
    OpenDynamic(OpenReason),
}

impl Resolution {
    fn unresolved(name: &str) -> Self {
        Self::OpenDynamic(OpenReason::Unresolved(name.into()))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum OpenReason {
    Unresolved(BindingName),
    MissingPackage {
        package: PackageName,
        binding: Option<BindingName>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum MetadataBinding {
    PackageName,
    S3MethodsTable,
    Namespace,
}

impl MetadataBinding {
    pub(super) const ALL: [Self; 3] = [Self::PackageName, Self::S3MethodsTable, Self::Namespace];

    pub(super) fn of(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|metadata| metadata.name() == name)
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::PackageName => ".packageName",
            Self::S3MethodsTable => ".__S3MethodsTable__.",
            Self::Namespace => ".__NAMESPACE__.",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lookup {
    AnyObject,
    Function,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum BindingTarget {
    Base,
    Namespace {
        package: PackageId,
        binding: BindingName,
    },
    Imported {
        package: PackageId,
        binding: BindingName,
    },
    Private {
        package: PackageId,
        environment: EnvironmentLabel,
        binding: BindingName,
    },
    Native {
        package: PackageId,
        component: ComponentName,
        binding: BindingName,
    },
    External {
        package: PackageId,
        binding: BindingName,
    },
    Metadata {
        package: PackageId,
        binding: MetadataBinding,
    },
}

impl<P: PackageProvider> AnalyzerState<P> {
    pub(super) fn namespace_imports(
        &self,
        package: PackageId,
        image: &PackageImage,
    ) -> Result<Arc<NamespaceImports>> {
        let _span = profile::span(Probe::NamespaceImports);
        if let Some(imports) = self.namespace_imports.lock().get(&package) {
            return Ok(Arc::clone(imports));
        }
        let mut imports = NamespaceImports::default();
        for import in &image.index.imports {
            match import {
                ImportSpec::From { package, bindings } => imports.add_import_from(
                    package.clone(),
                    bindings
                        .iter()
                        .map(|binding| (binding.local.clone(), binding.remote.clone())),
                ),
                ImportSpec::All {
                    package: package_name,
                    except,
                } => {
                    let exports = match self.packages.resolve(package_name)? {
                        Some(foreign) => Some(self.packages.index(foreign)?.exports.clone()),
                        None => None,
                    };
                    imports.add_import_all(package_name.clone(), exports, except.iter().cloned());
                }
            }
        }
        let imports = Arc::new(imports);
        self.namespace_imports
            .lock()
            .insert(package, Arc::clone(&imports));
        Ok(imports)
    }

    fn namespace_shadowed_names<'a>(
        &self,
        package: PackageId,
        image: &PackageImage,
        indexed: impl Iterator<Item = &'a BindingName>,
    ) -> Result<BTreeSet<BindingName>> {
        self.seal_namespace(package)?;
        let mut shadowed = BTreeSet::new();
        for name in indexed {
            if !self.holds_value(package, name)? {
                shadowed.insert(name.clone());
            }
        }
        shadowed.extend(
            self.loaded(package)?
                .namespace
                .lock()
                .bindings
                .iter()
                .cloned(),
        );
        shadowed.extend(
            image
                .index
                .dynlibs
                .iter()
                .flat_map(NativeComponent::bindings)
                .map(|symbol| symbol.binding),
        );
        Ok(shadowed)
    }

    fn namespace_shadow_base(
        &self,
        package: PackageId,
        image: &PackageImage,
    ) -> Result<Arc<BTreeSet<BindingName>>> {
        self.seal_namespace(package)?;
        let loaded = self.loaded(package)?;
        let version = loaded.namespace.lock().bindings.len();
        let known = self.shadow_bases.lock().get(&package).cloned();
        if let Some((known_version, base)) = known
            && known_version == version
        {
            return Ok(base);
        }
        let base = Arc::new(self.namespace_shadowed_names(
            package,
            image,
            image.index.binding_names.iter(),
        )?);
        self.shadow_bases
            .lock()
            .insert(package, (version, Arc::clone(&base)));
        Ok(base)
    }

    pub(super) fn oak_parse_context(
        &self,
        package: PackageId,
        image: &PackageImage,
        lexical_environment: &EnvironmentLabel,
        source_key: &SourceKey,
    ) -> Result<OakParseContext> {
        let _span = profile::span(Probe::OakParseContext);
        let frame = self
            .reachable_frames
            .access(&self.packages.name(package), source_key);
        let base = self.namespace_shadow_base(package, image)?;
        let mut extra_shadowed = BTreeSet::new();
        let mut current = Some(lexical_environment.clone());
        let mut seen = HashSet::new();
        while let Some(label) = current.take() {
            let Some(private) = image
                .private_environment(&label)
                .filter(|_| seen.insert(label.clone()))
            else {
                break;
            };
            extra_shadowed.extend(
                private
                    .bindings
                    .iter()
                    .filter(|(name, binding)| {
                        !self.packages.is_base_binding(name) || !binding.object.is_value()
                    })
                    .map(|(name, _)| name.clone()),
            );
            current = Some(private.parent.clone());
        }

        let imports = self.namespace_imports(package, image)?;
        if extra_shadowed.is_empty() {
            return Ok(
                OakParseContext::with_imports(SharedNames::from(base), imports)
                    .with_frame_access(frame),
            );
        }
        let mut shadowed = (*base).clone();
        shadowed.extend(extra_shadowed);
        Ok(
            OakParseContext::with_imports(SharedNames::from(shadowed), imports)
                .with_frame_access(frame),
        )
    }

    pub(super) fn resolve_lexical_name(
        &self,
        current: PackageId,
        image: &PackageImage,
        lexical_environment: &EnvironmentLabel,
        name: &str,
    ) -> Result<Resolution> {
        self.resolve_lexically(current, image, lexical_environment, name, Lookup::AnyObject)
    }

    pub(super) fn resolve_function_name(
        &self,
        current: PackageId,
        image: &PackageImage,
        lexical_environment: &EnvironmentLabel,
        name: &str,
    ) -> Result<Resolution> {
        self.resolve_lexically(current, image, lexical_environment, name, Lookup::Function)
    }

    pub(super) fn holds_value(&self, package: PackageId, name: &str) -> Result<bool> {
        if self.packages.name(package) == "base"
            || !self.packages.is_base_binding(name)
            || !self.image(package)?.index.binding_names.contains(name)
        {
            return Ok(false);
        }
        Ok(self
            .packages
            .binding_image(package, name)?
            .binding(name)
            .is_some_and(|binding| binding.object.is_value()))
    }

    fn resolve_lexically(
        &self,
        current: PackageId,
        image: &PackageImage,
        lexical_environment: &EnvironmentLabel,
        name: &str,
        lookup: Lookup,
    ) -> Result<Resolution> {
        let _span = profile::span(Probe::ResolveLexicalName);
        let mut environment = lexical_environment.clone();
        let mut checkpoint: Option<EnvironmentLabel> = None;
        let (mut steps, mut window) = (0_usize, 1_usize);
        loop {
            if checkpoint.as_ref() == Some(&environment) {
                return Ok(Resolution::unresolved(name));
            }
            steps += 1;
            if steps == window {
                checkpoint = Some(environment.clone());
                window *= 2;
                steps = 0;
            }
            if let Some(private) = image.private_environment(&environment) {
                if private.bindings.get(name).is_some_and(|binding| {
                    lookup == Lookup::AnyObject
                        || !self.packages.is_base_binding(name)
                        || !binding.object.is_value()
                }) {
                    return Ok(Resolution::Static(BindingTarget::Private {
                        package: current,
                        environment: private.id.clone(),
                        binding: name.into(),
                    }));
                }
                environment = private.parent.clone();
                continue;
            }
            return match &environment {
                EnvironmentLabel::Namespace(package)
                    if package.as_str() == self.packages.name(current).as_str() =>
                {
                    self.resolve_in_namespace(current, image, name, lookup)
                }
                EnvironmentLabel::Namespace(package) => {
                    self.resolve_foreign_namespace(package, name, lookup)
                }
                EnvironmentLabel::Base if self.packages.is_base_binding(name) => {
                    Ok(Resolution::Static(BindingTarget::Base))
                }
                _ => Ok(Resolution::unresolved(name)),
            };
        }
    }

    fn resolve_foreign_namespace(
        &self,
        package: &str,
        name: &str,
        lookup: Lookup,
    ) -> Result<Resolution> {
        let Some(foreign) = self.packages.resolve(package)? else {
            return Ok(Resolution::OpenDynamic(OpenReason::MissingPackage {
                package: package.into(),
                binding: Some(name.into()),
            }));
        };
        if self.packages.is_external(foreign) {
            self.external.lock().insert(foreign);
            return Ok(Resolution::Static(BindingTarget::External {
                package: foreign,
                binding: name.into(),
            }));
        }
        let foreign_image = self.image(foreign)?;
        self.resolve_in_namespace(foreign, &foreign_image, name, lookup)
    }

    pub(super) fn resolve_name(
        &self,
        current: PackageId,
        image: &PackageImage,
        name: &str,
    ) -> Result<Resolution> {
        self.resolve_in_namespace(current, image, name, Lookup::AnyObject)
    }

    fn resolve_in_namespace(
        &self,
        current: PackageId,
        image: &PackageImage,
        name: &str,
        lookup: Lookup,
    ) -> Result<Resolution> {
        self.seal_namespace(current)?;
        if let Some(binding) = MetadataBinding::of(name) {
            return Ok(Resolution::Static(BindingTarget::Metadata {
                package: current,
                binding,
            }));
        }
        let skips_value = lookup == Lookup::Function && self.holds_value(current, name)?;
        if !skips_value
            && (image.index.binding_names.contains(name)
                || self.namespace_declares(current, name)?)
        {
            return Ok(Resolution::Static(BindingTarget::Namespace {
                package: current,
                binding: name.into(),
            }));
        }

        if let Some(component) = self.loaded(current)?.native_bindings.sole_component(name) {
            return Ok(Resolution::Static(BindingTarget::Native {
                package: current,
                component: component.clone(),
                binding: name.into(),
            }));
        }

        match self.namespace_imports(current, image)?.resolve(name) {
            NamespaceImportResolution::Imported {
                package: package_name,
                binding,
                ..
            } => {
                let Some(foreign) = self.packages.resolve(&package_name)? else {
                    return Ok(Resolution::OpenDynamic(OpenReason::MissingPackage {
                        package: package_name,
                        binding: Some(binding),
                    }));
                };
                let (foreign, binding) = self.defining_binding(foreign, binding)?;
                return Ok(if self.packages.is_external(foreign) {
                    self.external.lock().insert(foreign);
                    Resolution::Static(BindingTarget::External {
                        package: foreign,
                        binding,
                    })
                } else {
                    Resolution::Static(BindingTarget::Imported {
                        package: foreign,
                        binding,
                    })
                });
            }
            NamespaceImportResolution::MissingImportAll { package, binding } => {
                return Ok(Resolution::OpenDynamic(OpenReason::MissingPackage {
                    package,
                    binding: Some(binding),
                }));
            }
            NamespaceImportResolution::BaseFallback => {}
        }

        if self.packages.is_base_binding(name) {
            Ok(Resolution::Static(BindingTarget::Base))
        } else {
            Ok(Resolution::unresolved(name))
        }
    }

    pub(super) fn defining_binding(
        &self,
        package: PackageId,
        binding: BindingName,
    ) -> Result<(PackageId, BindingName)> {
        let mut seen = HashSet::new();
        let mut current = (package, binding.clone());
        while seen.insert(current.clone()) {
            let Some(next) = self.import_supplying(current.0, &current.1)? else {
                return Ok(current);
            };
            current = next;
        }
        Ok((package, binding))
    }

    fn import_supplying(
        &self,
        package: PackageId,
        binding: &BindingName,
    ) -> Result<Option<(PackageId, BindingName)>> {
        if self.packages.is_external(package)
            || self
                .packages
                .index(package)?
                .binding_names
                .contains(binding)
            || MetadataBinding::of(binding).is_some()
        {
            return Ok(None);
        }
        self.seal_namespace(package)?;
        if self.namespace_declares(package, binding)?
            || self
                .loaded(package)?
                .native_bindings
                .sole_component(binding)
                .is_some()
        {
            return Ok(None);
        }
        let image = self.image(package)?;
        match self.namespace_imports(package, &image)?.resolve(binding) {
            NamespaceImportResolution::Imported {
                package, binding, ..
            } => Ok(self
                .packages
                .resolve(&package)?
                .map(|package| (package, binding))),
            NamespaceImportResolution::MissingImportAll { .. }
            | NamespaceImportResolution::BaseFallback => Ok(None),
        }
    }

    pub(super) fn require_resolved(
        &self,
        from: NodeId,
        requester: PackageId,
        binding: Option<&str>,
        resolved: Resolution,
        span: Span,
        use_kind: ReferenceUse,
    ) {
        match resolved {
            Resolution::Static(BindingTarget::Namespace { package, binding }) => self
                .require_binding_at(
                    from,
                    Need::Binding {
                        package,
                        binding: binding.clone(),
                    },
                    EdgeKind::Lexical,
                    format!("lexical reference `{binding}`"),
                    Some(span),
                    use_kind,
                ),
            Resolution::Static(BindingTarget::Private {
                package,
                environment,
                binding,
            }) => self.require_at(
                from,
                Need::PrivateBinding {
                    package,
                    environment: environment.clone(),
                    binding: binding.clone(),
                },
                EdgeKind::Lexical,
                format!("lexical private reference `{binding}` in {environment}"),
                Some(span),
            ),
            Resolution::Static(BindingTarget::Native {
                package,
                component,
                binding,
            }) => self.require_at(
                from,
                Need::Native {
                    package,
                    component: component.clone(),
                },
                EdgeKind::Native,
                format!("registered native symbol `{binding}` is provided by `{component}`"),
                Some(span),
            ),
            Resolution::Static(BindingTarget::Imported { package, binding }) => {
                self.require_at(
                    from,
                    Need::Activation { package },
                    EdgeKind::Import,
                    "imported binding requires namespace activation",
                    Some(span.clone()),
                );
                self.require_binding_at(
                    from,
                    Need::Binding {
                        package,
                        binding: binding.clone(),
                    },
                    EdgeKind::Import,
                    format!("imported binding `{binding}`"),
                    Some(span),
                    use_kind,
                );
            }
            Resolution::Static(BindingTarget::External {
                package,
                binding: provided,
            }) => {
                self.observe_external_use(
                    package,
                    FunctionUse {
                        node: from,
                        package: requester,
                        binding: binding.map(BindingName::from),
                        function: Some(provided.clone()),
                        span: Some(span.clone()),
                    },
                );
                let node = self.external_binding(
                    package,
                    &provided,
                    ExternalBindingAccess::Exported,
                    Some(span.clone()),
                );
                self.depend(
                    from,
                    node,
                    EdgeKind::Import,
                    format!("External imported binding `{provided}`"),
                    Some(span),
                );
            }
            Resolution::Static(BindingTarget::Metadata {
                package,
                binding: metadata,
            }) => {
                let node = self.graph.lock().add_node(
                    self.packages.name(package),
                    NodeKind::PackageMetadata {
                        name: BindingName::from(metadata.name()),
                    },
                    Some(span.clone()),
                );
                self.depend(
                    from,
                    node,
                    EdgeKind::Lexical,
                    format!("package metadata reference `{}`", metadata.name()),
                    Some(span.clone()),
                );
                if metadata == MetadataBinding::Namespace && !self.is_root(package) {
                    self.diagnostic(
                        from,
                        requester,
                        binding,
                        RejectCode::DynamicLookup,
                        "synthetic dependency directly observes .__NAMESPACE__., which is intentionally not constructed",
                        Some(span),
                    );
                }
            }
            Resolution::OpenDynamic(OpenReason::MissingPackage { package, binding }) => {
                let detail = binding.as_deref().map_or_else(
                    || format!("reachable reference requires missing namespace {package}"),
                    |name| {
                        format!("imported binding `{name}` requires missing namespace {package}")
                    },
                );
                self.record_missing_package(
                    from,
                    requester,
                    &package,
                    EdgeKind::Import,
                    detail,
                    Some(span),
                );
            }
            Resolution::Static(BindingTarget::Base) => {}
            Resolution::OpenDynamic(OpenReason::Unresolved(name)) => {
                self.observe_class_use(FunctionUse {
                    node: from,
                    package: requester,
                    binding: binding.map(BindingName::from),
                    function: Some(BindingName::from(name.as_str())),
                    span: Some(span.clone()),
                });
                self.dynamic_names
                    .lock()
                    .observe_unresolved(UnresolvedName {
                        package: requester,
                        binding: binding.map(BindingName::from),
                        name: BindingName::from(name.as_str()),
                        span,
                    });
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReferenceUse {
    Recorded,
    Unrecorded,
}

impl<P: PackageProvider> AnalyzerState<P> {
    pub(super) fn require_binding_at(
        &self,
        from: NodeId,
        need: Need,
        kind: EdgeKind,
        reason: String,
        span: Option<Span>,
        use_kind: ReferenceUse,
    ) {
        match use_kind {
            ReferenceUse::Recorded => self.require_classified_at(from, need, kind, reason, span),
            ReferenceUse::Unrecorded => self.require_at(from, need, kind, reason, span),
        }
    }
}
