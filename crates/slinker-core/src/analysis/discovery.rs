use super::invocation::PinnedUse;
use super::relocation::{DefaultedResource, PendingRelocation};
use super::resolution::ReferenceUse;
use super::s3::CallableId;
use super::state::{AnalyzerState, Caller, ParsedSite};
use crate::Result;
use crate::analysis::{EdgeKind, Need, NodeId, RejectCode};
use crate::ir::{BindingLookup, ExternalBindingAccess};
use crate::package::PackageRole;
use crate::package::{PackageId, PackageProvider, ResourcePath};
use crate::syntax::PackageRef;
use crate::syntax::ResourceRef;
use crate::syntax::{CallSite, ParsedExpression, ParsedRFile, ResourceArguments, ResourcePackage};

impl<P: PackageProvider> AnalyzerState<P> {
    pub(super) fn namespace_access(
        &self,
        from: NodeId,
        current: PackageId,
        reference: &PackageRef,
        use_kind: ReferenceUse,
    ) -> Result<()> {
        if reference.package == "base" {
            return Ok(());
        }
        if self.package_is_suggested_only(current, &reference.package)?
            && !self.optional_package_selected(&reference.package)
        {
            return Ok(());
        }
        let Some(foreign) = self.packages.resolve(&reference.package)? else {
            self.record_missing_package(
                from,
                current,
                &reference.package,
                EdgeKind::PackageQualified,
                format!(
                    "reachable {}{}{} access",
                    reference.package,
                    if reference.internal { ":::" } else { "::" },
                    reference.symbol
                ),
                Some(reference.span.clone()),
            );
            return Ok(());
        };
        if self.is_root(current) && foreign == current {
            let binding = if reference.internal {
                reference.symbol.clone()
            } else {
                let index = self.packages.index(foreign)?;
                index
                    .exports
                    .get(reference.symbol.as_str())
                    .cloned()
                    .unwrap_or_else(|| reference.symbol.clone())
            };
            self.require_binding_at(
                from,
                Need::Binding {
                    package: current,
                    binding: binding.clone(),
                },
                EdgeKind::PackageQualified,
                format!(
                    "root self access {}{}{} resolves to `{binding}`",
                    reference.package,
                    if reference.internal { ":::" } else { "::" },
                    reference.symbol
                ),
                Some(reference.span.clone()),
                use_kind,
            );
            return Ok(());
        }
        if self.packages.is_external(foreign) {
            self.external.lock().insert(foreign);
            let external = self.external_binding(
                foreign,
                &reference.symbol,
                if reference.internal {
                    ExternalBindingAccess::Internal
                } else {
                    ExternalBindingAccess::Exported
                },
                Some(reference.span.clone()),
            );
            self.depend(
                from,
                external,
                EdgeKind::PackageQualified,
                format!(
                    "{} access to External binding",
                    if reference.internal { ":::" } else { "::" }
                ),
                Some(reference.span.clone()),
            );
            return Ok(());
        }
        let index = self.packages.index(foreign)?;
        if !reference.internal
            && !index.exports.contains_key(reference.symbol.as_str())
            && index.data.defines(&reference.symbol)
        {
            self.dataset_access(from, foreign, reference);
            return Ok(());
        }
        let binding = if reference.internal {
            reference.symbol.clone()
        } else {
            let Some(binding) = index.exports.get(reference.symbol.as_str()) else {
                self.diagnostic(
                    from,
                    current,
                    None,
                    RejectCode::DynamicLookup,
                    format!(
                        "`{}::{}` is not exported; its lookup error cannot be relocated",
                        reference.package, reference.symbol
                    ),
                    Some(reference.span.clone()),
                );
                return Ok(());
            };
            binding.clone()
        };
        self.require_at(
            from,
            Need::Activation { package: foreign },
            EdgeKind::NamespaceLoad,
            "qualified namespace access requires activation",
            Some(reference.span.clone()),
        );
        self.require_binding_at(
            from,
            Need::Binding {
                package: foreign,
                binding: binding.clone(),
            },
            EdgeKind::PackageQualified,
            format!(
                "{}{}{} resolves to `{binding}`",
                reference.package,
                if reference.internal { ":::" } else { "::" },
                reference.symbol
            ),
            Some(reference.span.clone()),
            use_kind,
        );
        self.relocations
            .lock()
            .push(PendingRelocation::NamespaceAccess {
                source: reference.span.clone(),
                package: foreign,
                binding,
                lookup: if reference.internal {
                    BindingLookup::Internal
                } else {
                    BindingLookup::Exported {
                        name: reference.symbol.clone(),
                    }
                },
            });
        Ok(())
    }

    pub(super) fn resource_access(
        &self,
        site: ParsedSite<'_>,
        parsed: &ParsedRFile,
        expression: &ParsedExpression,
        resource: &ResourceRef,
    ) -> Result<()> {
        let (from, current) = (site.node, site.package);
        let package_name = match &resource.package {
            ResourcePackage::Literal(name) => name.clone(),
            ResourcePackage::Computed(binding) => {
                let declared = binding
                    .as_ref()
                    .and_then(|binding| parsed.string_domain_for(binding, resource.scope));
                let Some(names) = declared else {
                    let pinned = binding.as_ref().and_then(|binding| {
                        expression
                            .pinned_defaults
                            .iter()
                            .find(|pinned| pinned.name == binding.name)
                    });
                    let Some(pinned) = pinned else {
                        self.relocations.lock().dynamic_resource_lookups.push((
                            from,
                            current,
                            resource.span.clone(),
                        ));
                        return Ok(());
                    };
                    self.invocations.lock().pin_default(PinnedUse {
                        node: from,
                        package: current,
                        callable: CallableId {
                            package: current,
                            binding: site.binding.into(),
                        },
                        formals: expression
                            .parameters
                            .iter()
                            .map(|parameter| parameter.as_str().to_owned())
                            .collect(),
                        formal: pinned.name.as_str().to_owned(),
                        value: pinned.value.as_str().to_owned(),
                        span: resource.span.clone(),
                    });
                    self.relocations
                        .lock()
                        .defaulted_resources
                        .push(DefaultedResource {
                            node: from,
                            owner: current,
                            package: pinned.value.as_str().into(),
                            reference: resource.clone(),
                        });
                    return Ok(());
                };
                for name in names {
                    let linked = self
                        .resource_package(from, current, resource, &name)?
                        .is_some_and(|package| self.packages.role(package) == PackageRole::Linked);
                    if linked {
                        self.diagnostic(
                            from,
                            current,
                            None,
                            RejectCode::DynamicLookup,
                            format!(
                                "system.file() can name Linked `{name}` through a declared computed package, whose installation slinker removes"
                            ),
                            Some(resource.span.clone()),
                        );
                    }
                }
                return Ok(());
            }
        };
        self.literal_resource_access(from, current, resource, &package_name)
    }

    pub(super) fn literal_resource_access(
        &self,
        from: NodeId,
        current: PackageId,
        resource: &ResourceRef,
        package_name: &str,
    ) -> Result<()> {
        let Some(foreign) = self.resource_package(from, current, resource, package_name)? else {
            return Ok(());
        };
        let ResourceArguments::Static { path, must_work } = &resource.arguments else {
            self.diagnostic(
                from,
                current,
                None,
                RejectCode::DynamicLookup,
                format!("system.file() arguments for Linked {package_name} cannot be relocated without changing their evaluation or library lookup"),
                Some(resource.span.clone()),
            );
            return Ok(());
        };
        let path = match path.parse::<ResourcePath>() {
            Ok(path) => path,
            Err(error) => {
                self.diagnostic(
                    from,
                    current,
                    None,
                    RejectCode::UnsupportedResourcePath,
                    format!("{error}: {package_name}"),
                    Some(resource.span.clone()),
                );
                return Ok(());
            }
        };
        if !self.packages.resource_exists(foreign, &path)? {
            if *must_work {
                self.diagnostic(
                        from,
                        current,
                        None,
                        RejectCode::MissingResource,
                        format!("system.file(..., mustWork = TRUE) requires absent path {package_name}/{path}"),
                        Some(resource.span.clone()),
                    );
            } else {
                self.relocations
                    .lock()
                    .push(PendingRelocation::AbsentResource {
                        source: resource.span.clone(),
                    });
            }
            return Ok(());
        }
        self.require_at(
            from,
            Need::Resource {
                package: foreign,
                resource: path.clone(),
            },
            EdgeKind::Resource,
            format!("system.file requires {package_name}/{path}"),
            Some(resource.span.clone()),
        );
        self.relocations
            .lock()
            .push(PendingRelocation::ResourceAccess {
                source: resource.span.clone(),
                package: foreign,
                resource: path,
            });
        Ok(())
    }

    fn resource_package(
        &self,
        from: NodeId,
        current: PackageId,
        resource: &ResourceRef,
        name: &str,
    ) -> Result<Option<PackageId>> {
        if self.is_root(current) && name == self.packages.name(current) {
            return Ok(None);
        }
        if self.package_is_suggested_only(current, name)? && !self.optional_package_selected(name) {
            return Ok(None);
        }
        let Some(foreign) = self.packages.resolve(name)? else {
            self.record_missing_package(
                from,
                current,
                name,
                EdgeKind::Resource,
                format!("system.file references package {name}"),
                Some(resource.span.clone()),
            );
            return Ok(None);
        };
        if self.packages.is_external(foreign) {
            self.external.lock().insert(foreign);
            return Ok(None);
        }
        Ok(Some(foreign))
    }

    pub(super) fn dynamic_package_name(
        &self,
        Caller {
            node: from,
            package: current,
            binding,
        }: Caller<'_>,
        call: &CallSite,
    ) {
        self.diagnostic(
            from,
            current,
            Some(binding),
            RejectCode::DynamicPackageDiscovery,
            format!(
                "{}() with a dynamic package name can name a Linked package",
                call.callee
            ),
            Some(call.span.clone()),
        );
    }

    pub(super) fn unrewritable_package_call(
        &self,
        from: NodeId,
        current: PackageId,
        call: &CallSite,
        name: &str,
    ) {
        self.diagnostic(
            from,
            current,
            None,
            RejectCode::UnsupportedRootTransformation,
            format!(
                "{}() on Linked `{name}` has no equivalent on its private namespace",
                call.callee
            ),
            Some(call.span.clone()),
        );
    }

    pub(super) fn missing_package_call(
        &self,
        from: NodeId,
        current: PackageId,
        call: &CallSite,
        name: &str,
    ) {
        self.record_missing_package(
            from,
            current,
            name,
            EdgeKind::Discovery,
            format!("{} requires unavailable package {name}", call.callee),
            Some(call.span.clone()),
        );
    }

    pub(super) fn discovered_package(
        &self,
        from: NodeId,
        current: PackageId,
        call: &CallSite,
        name: &str,
    ) -> Result<Discovered> {
        if name == self.packages.name(current) {
            return Ok(if self.is_root(current) {
                Discovered::Settled
            } else {
                Discovered::Linked(current)
            });
        }
        let selected = self.optional_package_selected(name);
        if !selected && self.package_is_suggested_only(current, name)? {
            return Ok(Discovered::Optional);
        }
        let Some(target) = self.packages.resolve(name)? else {
            return Ok(if selected {
                self.record_missing_package(
                    from,
                    current,
                    name,
                    EdgeKind::Discovery,
                    format!("{} requires unavailable package {name}", call.callee),
                    Some(call.span.clone()),
                );
                Discovered::Settled
            } else {
                Discovered::Missing
            });
        };
        if self.packages.is_external(target) {
            self.external.lock().insert(target);
            return Ok(Discovered::Settled);
        }
        if self.is_root(target) {
            return Ok(Discovered::Settled);
        }
        if !selected && !self.package_is_required(current, name)? {
            self.diagnostic(
                from,
                current,
                None,
                RejectCode::DynamicPackageDiscovery,
                format!(
                    "{}() names `{name}`, which is installed but not a declared dependency of `{}`",
                    call.callee,
                    self.packages.name(current)
                ),
                Some(call.span.clone()),
            );
            return Ok(Discovered::Settled);
        }
        Ok(Discovered::Linked(target))
    }
}

pub(super) enum Discovered {
    Linked(PackageId),
    Settled,
    Optional,
    Missing,
}
