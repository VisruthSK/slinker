use super::invocation::PinnedUse;
use super::kept_access::AccessText;
use super::relocation::{AccessedValue, DefaultedResource, PendingRelocation};
use super::resolution::{BindingTarget, ReferenceUse, Resolution};
use super::s3::CallableId;
use super::s4::FunctionUse;
use super::state::{AnalyzerState, Caller, ParsedSite};
use crate::Result;
use crate::analysis::{EdgeKind, Need, NodeId, RejectCode};
use crate::ir::{BindingLookup, ExternalBindingAccess};
use crate::package::PackageRole;
use crate::package::{BindingName, PackageId, PackageProvider, ResourcePath};
use crate::syntax::PackageRef;
use crate::syntax::ResourceRef;
use crate::syntax::{CallSite, ParsedExpression, ParsedRFile, ResourceArguments, ResourcePackage};

impl<P: PackageProvider> AnalyzerState<P> {
    pub(super) fn namespace_access(
        &self,
        site: ParsedSite<'_>,
        reference: &PackageRef,
        use_kind: ReferenceUse,
        text: AccessText,
    ) -> Result<()> {
        let (source_id, from, current) = (site.source, site.node, site.package);
        if reference.package == "base" {
            return Ok(());
        }
        if self.package_is_optional_only(current, &reference.package)?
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
                Some(reference.span.in_source(source_id)),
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
                Some(reference.span.in_source(source_id)),
                use_kind,
            );
            return Ok(());
        }
        if self.packages.is_external(foreign) {
            self.external.lock().insert(foreign);
            self.observe_external_use(
                foreign,
                FunctionUse {
                    node: from,
                    package: current,
                    binding: None,
                    function: Some(BindingName::from(reference.symbol.as_str())),
                    span: Some(reference.span.in_source(source_id)),
                },
            );
            let external = self.external_binding(
                foreign,
                &reference.symbol,
                if reference.internal {
                    ExternalBindingAccess::Internal
                } else {
                    ExternalBindingAccess::Exported
                },
                Some(reference.span.in_source(source_id)),
            );
            self.depend(
                from,
                external,
                EdgeKind::PackageQualified,
                format!(
                    "{} access to External binding",
                    if reference.internal { ":::" } else { "::" }
                ),
                Some(reference.span.in_source(source_id)),
            );
            return Ok(());
        }
        let index = self.packages.index(foreign)?;
        if !reference.internal
            && !index.exports.contains_key(reference.symbol.as_str())
            && index.data.defines(&reference.symbol)
        {
            self.dataset_access(source_id, from, foreign, reference, text);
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
                    Some(reference.span.in_source(source_id)),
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
            Some(reference.span.in_source(source_id)),
        );
        let (owner, owned) = if reference.internal {
            (foreign, binding.clone())
        } else {
            self.defining_binding(foreign, binding.clone())?
        };
        if owner != foreign {
            self.reexport_access(site, reference, (owner, owned.clone()), use_kind);
            self.relocations.lock().access(
                reference.span.in_source(source_id),
                reference,
                AccessedValue::Binding {
                    package: owner,
                    binding: owned,
                    lookup: BindingLookup::Exported {
                        exporter: foreign,
                        name: reference.symbol.clone(),
                    },
                },
                text,
            );
            return Ok(());
        }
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
            Some(reference.span.in_source(source_id)),
            use_kind,
        );
        self.relocations.lock().access(
            reference.span.in_source(source_id),
            reference,
            AccessedValue::Binding {
                package: foreign,
                binding,
                lookup: if reference.internal {
                    BindingLookup::Internal
                } else {
                    BindingLookup::Exported {
                        exporter: foreign,
                        name: reference.symbol.clone(),
                    }
                },
            },
            text,
        );
        Ok(())
    }

    fn reexport_access(
        &self,
        site: ParsedSite<'_>,
        reference: &PackageRef,
        (owner, binding): (PackageId, BindingName),
        use_kind: ReferenceUse,
    ) {
        let span = reference.span.in_source(site.source);
        let target = if self.packages.is_external(owner) {
            self.external.lock().insert(owner);
            BindingTarget::External {
                package: owner,
                binding,
            }
        } else {
            BindingTarget::Imported {
                package: owner,
                binding,
            }
        };
        self.require_resolved(
            site.node,
            owner,
            None,
            Resolution::Static(target),
            span,
            use_kind,
        );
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
                            resource.span.in_source(site.source),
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
                        span: resource.span.in_source(site.source),
                    });
                    self.relocations
                        .lock()
                        .defaulted_resources
                        .push(DefaultedResource {
                            source: site.source,
                            node: from,
                            owner: current,
                            package: pinned.value.as_str().into(),
                            reference: resource.clone(),
                        });
                    return Ok(());
                };
                for name in names {
                    let linked = self
                        .resource_package(site.source, from, current, resource, &name)?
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
                            Some(resource.span.in_source(site.source)),
                        );
                    }
                }
                return Ok(());
            }
        };
        self.literal_resource_access(site.source, from, current, resource, &package_name)
    }

    pub(super) fn literal_resource_access(
        &self,
        source_id: crate::syntax::SourceId,
        from: NodeId,
        current: PackageId,
        resource: &ResourceRef,
        package_name: &str,
    ) -> Result<()> {
        let Some(foreign) =
            self.resource_package(source_id, from, current, resource, package_name)?
        else {
            return Ok(());
        };
        let ResourceArguments::Static { path, must_work } = &resource.arguments else {
            self.diagnostic(
                from,
                current,
                None,
                RejectCode::DynamicLookup,
                format!("system.file() arguments for Linked {package_name} cannot be relocated without changing their evaluation or library lookup"),
                Some(resource.span.in_source(source_id)),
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
                    Some(resource.span.in_source(source_id)),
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
                        Some(resource.span.in_source(source_id)),
                    );
            } else {
                self.relocations
                    .lock()
                    .push(PendingRelocation::AbsentResource {
                        source: resource.span.in_source(source_id),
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
            Some(resource.span.in_source(source_id)),
        );
        self.relocations
            .lock()
            .push(PendingRelocation::ResourceAccess {
                source: resource.span.in_source(source_id),
                package: foreign,
                resource: path,
            });
        Ok(())
    }

    fn resource_package(
        &self,
        source_id: crate::syntax::SourceId,
        from: NodeId,
        current: PackageId,
        resource: &ResourceRef,
        name: &str,
    ) -> Result<Option<PackageId>> {
        if self.is_root(current) && name == self.packages.name(current) {
            return Ok(None);
        }
        if self.package_is_optional_only(current, name)? && !self.optional_package_selected(name) {
            return Ok(None);
        }
        let Some(foreign) = self.packages.resolve(name)? else {
            self.record_missing_package(
                from,
                current,
                name,
                EdgeKind::Resource,
                format!("system.file references package {name}"),
                Some(resource.span.in_source(source_id)),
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
            source: source_id,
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
            Some(call.span.in_source(source_id)),
        );
    }

    pub(super) fn unrewritable_package_call(
        &self,
        source_id: crate::syntax::SourceId,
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
            Some(call.span.in_source(source_id)),
        );
    }

    pub(super) fn missing_package_call(
        &self,
        source_id: crate::syntax::SourceId,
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
            Some(call.span.in_source(source_id)),
        );
    }

    pub(super) fn undeclared_package_call(
        &self,
        source_id: crate::syntax::SourceId,
        from: NodeId,
        current: PackageId,
        call: &CallSite,
        name: &str,
    ) {
        self.diagnostic(
            from,
            current,
            None,
            RejectCode::DynamicPackageDiscovery,
            format!(
                "{}() names `{name}`, which the DESCRIPTION of `{}` does not list; add it to Imports or Suggests",
                call.callee,
                self.packages.name(current)
            ),
            Some(call.span.in_source(source_id)),
        );
    }

    pub(super) fn discovered_package(
        &self,
        source_id: crate::syntax::SourceId,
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
        if !selected && self.package_is_optional_only(current, name)? {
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
                    Some(call.span.in_source(source_id)),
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
            self.undeclared_package_call(source_id, from, current, call, name);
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
