use super::arguments::{looks_up_functions, matched_arg_index, matched_static_arg};
use super::dependencies::{MemberExecution, StoredFunctionUse};
use super::dynamic_names::{CreatedName, CreatorOperation, NameCreator};
use super::load_classes::S3Method;
use super::need::WorkKey;
use super::parse_cache::ParseState;
use super::reflection::{ImportRecordsOf, LinkedRead, ProcessObservation, WritePastNamespaces};
use super::resolution::{BindingTarget, OpenReason, ReferenceUse, Resolution};
use super::s3::{CallableId, callable_target};
use super::s4::FunctionUse;
use super::scheduler::Claim;
use super::state::{AnalyzerState, CodeHolder, ParseRequest, ParsedSite};
use crate::analysis::{EdgeKind, LifecycleHook, Need, NodeId, RejectCode};
use crate::ir::ExternalBindingAccess;
use crate::package::EnvironmentLabel;
use crate::package::PackageRole;
use crate::package::{
    BindingName, BindingRepresentation, CanonicalSyntax, ClosureSource, CodeForm, MemberPath,
    ObjectImage, ObjectKind, PackageId, PackageImage, PackageProvider, SyntaxValidation,
};
use crate::profile::{self, Counter, Probe};
use crate::syntax::{
    ActiveBindingDef, CallSite, FunctionSource, NameRefKind, NamespaceInfoReceiver,
    NamespaceUseKind, ParsedExpression, ParsedRFile, QuotedName, SemanticIssueKind, SourceId,
    SourceKey, Span, StaticArg, StaticEnvironment, SyntaxEffect, SyntaxEffectKind, TextRange,
};
use crate::{Error, Result};
use std::sync::Arc;

struct ClosureSite<'a> {
    node: NodeId,
    package: PackageId,
    image: &'a Arc<PackageImage>,
    owner: &'a SourceKey,
    key: &'a SourceKey,
    closure: &'a ClosureSource,
}

#[derive(Clone, Copy)]
struct ObjectSite<'a> {
    node: NodeId,
    package: PackageId,
    binding: &'a BindingName,
    private: Option<&'a EnvironmentLabel>,
}

impl<P: PackageProvider> AnalyzerState<P> {
    pub(super) fn process_closure_execution(
        &self,
        id: PackageId,
        owner: &SourceKey,
        path: &MemberPath,
        enclosure: &EnvironmentLabel,
    ) -> Result<()> {
        let node = self.need_node(&Need::ClosureExecution {
            package: id,
            owner: owner.clone(),
            path: path.clone(),
            enclosure: enclosure.clone(),
        });
        let image = self.image(id)?;
        let object = match owner {
            SourceKey::Binding(name) => image.binding(name).map(|binding| &binding.object),
            SourceKey::Private {
                environment,
                binding,
            } => image
                .private_binding(environment, binding)
                .map(|binding| &binding.object),
            SourceKey::Closure { .. } => None,
        };
        let closure = object.and_then(|object| {
            object
                .embedded_closures
                .iter()
                .find(|closure| &closure.path == path && &closure.environment == enclosure)
        });
        let Some(closure) = closure else {
            return Err(Error::Analysis(
                "installed embedded closure is missing from its frozen binding".into(),
            ));
        };
        let key = SourceKey::Closure {
            owner: Box::new(owner.clone()),
            path: path.clone(),
            environment: enclosure.clone(),
        };
        let source = ClosureSource {
            source: Arc::clone(&closure.source),
            environment: enclosure.clone(),
        };
        self.analyze_closure(&ClosureSite {
            node,
            package: id,
            image: &image,
            owner,
            key: &key,
            closure: &source,
        })
    }

    pub(super) fn process_binding(&self, id: PackageId, binding: &BindingName) -> Result<()> {
        let node = self.need_node(&Need::Binding {
            package: id,
            binding: binding.clone(),
        });
        if self.packages.is_external(id) {
            self.external.lock().insert(id);
            return Ok(());
        }
        let image = self.binding_image(id, binding, Counter::BindingLoadProcess)?;
        let Some(binding_image) = image.binding(binding) else {
            return self.process_absent_binding(node, id, &image, binding);
        };
        self.diagnose_object(
            ObjectSite {
                node,
                package: id,
                binding,
                private: None,
            },
            &binding_image.object,
        );
        self.observe_object_classes(node, &image, &binding_image.object);
        self.retain_primitive_dispatch(node, id, binding, &binding_image.object)?;
        self.require_member_closures(
            node,
            id,
            &image,
            &SourceKey::Binding(binding.clone()),
            &binding_image.object,
        )?;
        if let Some(definition) = binding_image.object.definition() {
            let key = SourceKey::Binding(binding.clone());
            let site = ClosureSite {
                node,
                package: id,
                image: &image,
                owner: &key,
                key: &key,
                closure: definition.source,
            };
            if let Some(parsed) = self.parse_closure(&site)? {
                if definition.form == CodeForm::Delayed {
                    self.check_delayed_binding(&site, binding, &parsed);
                }
                self.check_linked_onload_libname(node, id, binding, &parsed);
                self.process_closure(&site, &parsed)?;
            }
        }
        Ok(())
    }

    fn process_absent_binding(
        &self,
        node: NodeId,
        id: PackageId,
        image: &Arc<PackageImage>,
        binding: &str,
    ) -> Result<()> {
        if binding != ".onLoad" && image.index.lifecycle.on_load {
            self.ensure_on_load_analyzed(id)?;
        }
        if self.namespace_declares(id, binding)? && !image.index.binding_names.contains(binding) {
            let lifecycle = self.need_node(&Need::Lifecycle {
                package: id,
                hook: LifecycleHook::OnLoad,
            });
            self.depend(
                node,
                lifecycle,
                EdgeKind::Lifecycle,
                format!("activation creates active binding `{binding}`"),
                None,
            );
            return Ok(());
        }
        if self.is_root(id)
            && image
                .index
                .exports
                .values()
                .any(|exported_binding| exported_binding == binding)
            && self.process_root_reexport(node, id, image, binding)?
        {
            return Ok(());
        }
        self.diagnostic(
            node,
            id,
            Some(binding),
            RejectCode::UnresolvedBinding,
            format!("installed namespace has no binding `{binding}`"),
            None,
        );
        Ok(())
    }

    fn process_root_reexport(
        &self,
        node: NodeId,
        id: PackageId,
        image: &Arc<PackageImage>,
        binding: &str,
    ) -> Result<bool> {
        let resolved = self.resolve_name(id, image, binding)?;
        match resolved {
            Resolution::Static(BindingTarget::Imported {
                package,
                binding: foreign_binding,
            }) => {
                self.require(
                    node,
                    Need::Activation { package },
                    EdgeKind::Export,
                    format!("root re-export `{binding}` requires namespace activation"),
                );
                self.require(
                    node,
                    Need::Binding { package, binding: foreign_binding.clone() },
                    EdgeKind::Export,
                    format!("root re-export `{binding}` resolves to imported binding `{foreign_binding}`"),
                );
                return Ok(true);
            }
            Resolution::Static(BindingTarget::External {
                package,
                binding: foreign_binding,
            }) => {
                self.observe_external_use(
                    package,
                    FunctionUse {
                        node,
                        package: self.root,
                        binding: Some(binding.into()),
                        function: Some(foreign_binding.clone()),
                        span: None,
                    },
                );
                let external = self.external_binding(
                    package,
                    &foreign_binding,
                    ExternalBindingAccess::Exported,
                    None,
                );
                self.depend(
                    node,
                    external,
                    EdgeKind::Export,
                    format!("root re-export `{binding}` resolves to External `{foreign_binding}`"),
                    None,
                );
                return Ok(true);
            }
            Resolution::Static(BindingTarget::Native {
                package,
                component,
                binding: native_binding,
            }) => {
                self.require(
                    node,
                    Need::Native { package, component: component.clone() },
                    EdgeKind::Export,
                    format!("root export `{binding}` resolves to registered native symbol `{native_binding}` in `{component}`"),
                );
                return Ok(true);
            }
            Resolution::Static(BindingTarget::Base | BindingTarget::Metadata { .. }) => {
                return Ok(true);
            }
            Resolution::OpenDynamic(OpenReason::MissingPackage {
                package,
                binding: foreign_binding,
            }) => {
                let detail = foreign_binding.as_deref().map_or_else(
                    || format!("root re-export `{binding}` requires missing namespace {package}"),
                    |name| format!("root re-export `{binding}` requires missing {package}::{name}"),
                );
                self.record_missing_package(node, id, &package, EdgeKind::Export, detail, None);
                return Ok(true);
            }
            Resolution::OpenDynamic(OpenReason::Unresolved(name)) => {
                self.diagnostic(
                    node,
                    id,
                    Some(binding),
                    RejectCode::UnresolvedBinding,
                    format!("exported name `{binding}` resolves to unknown binding `{name}`"),
                    None,
                );
                return Ok(true);
            }
            Resolution::Static(BindingTarget::Namespace { .. } | BindingTarget::Private { .. }) => {
            }
        }
        Ok(false)
    }

    fn check_delayed_binding(
        &self,
        site: &ClosureSite<'_>,
        binding: &BindingName,
        parsed: &ParsedRFile,
    ) {
        let own = EnvironmentLabel::namespace(&self.packages.name(site.package));
        let reason = if site.closure.environment != own {
            Some("is evaluated outside its own namespace")
        } else if parsed.expressions.iter().any(uses_own_frame) {
            Some("defines names in, or reads, the frame that evaluates it")
        } else {
            None
        };
        if let Some(reason) = reason {
            self.diagnostic(
                site.node,
                site.package,
                Some(binding),
                RejectCode::DelayedBinding,
                format!("delayed binding {reason}"),
                None,
            );
        }
    }

    fn check_linked_onload_libname(
        &self,
        node: NodeId,
        id: PackageId,
        binding: &BindingName,
        parsed: &ParsedRFile,
    ) {
        let reads_libname = binding == ".onLoad"
            && self.packages.role(id) == PackageRole::Linked
            && parsed.expressions.first().is_some_and(|expression| {
                expression
                    .parameters
                    .first()
                    .is_some_and(|libname| expression.used_parameters.contains(libname))
            });
        if reads_libname {
            self.diagnostic(
                node,
                id,
                Some(binding),
                RejectCode::UnsupportedLinkedLibname,
                "Linked .onLoad reads libname, which has no installed library once linked",
                None,
            );
        }
    }

    fn parse_closure(&self, site: &ClosureSite<'_>) -> Result<Option<Arc<ParsedRFile>>> {
        if site.closure.environment.is_unsupported() {
            self.diagnostic(
                site.node,
                site.package,
                Some(&site.owner.to_string()),
                RejectCode::UnknownClosureEnclosure,
                format!(
                    "closure enclosure `{}` cannot be modeled",
                    site.closure.environment
                ),
                None,
            );
        }
        self.parsed_source(
            site.package,
            &site.closure.source,
            site.image,
            &site.closure.environment,
            ParseRequest {
                source_key: site.key,
            },
        )
    }

    fn process_closure(&self, site: &ClosureSite<'_>, parsed: &ParsedRFile) -> Result<()> {
        let binding = site.owner.to_string();
        let site = ParsedSite {
            source: parsed.source,
            node: site.node,
            package: site.package,
            image: site.image,
            binding: &binding,
            lexical_environment: &site.closure.environment,
            holder: match site.key {
                SourceKey::Closure { .. } => CodeHolder::StoredValue,
                SourceKey::Binding(_) | SourceKey::Private { .. } => CodeHolder::Binding,
            },
        };
        match self.hold_private_options(site, parsed) {
            Some(remaining) => self.process_facts(site, &remaining),
            None => self.process_facts(site, parsed),
        }
    }

    fn analyze_closure(&self, site: &ClosureSite<'_>) -> Result<()> {
        if let Some(parsed) = self.parse_closure(site)? {
            self.process_closure(site, &parsed)?;
        }
        Ok(())
    }

    fn diagnose_object(&self, site: ObjectSite<'_>, object: &ObjectImage) {
        let ObjectSite {
            node,
            package,
            binding,
            private,
        } = site;
        let subject = private
            .map(|environment| format!("private binding {environment}${binding}: "))
            .unwrap_or_default();
        let issues = object
            .issues
            .iter()
            .map(|issue| format!("{}: {} ({})", issue.path, issue.kind, issue.detail))
            .collect::<Vec<_>>();
        let findings = [
            (!issues.is_empty()).then(|| (RejectCode::UnsupportedObject, issues.join("; "))),
            (object.representation == BindingRepresentation::ActiveBinding).then(|| {
                (
                    RejectCode::ActiveBinding,
                    "active binding is preserved without execution".to_owned(),
                )
            }),
            match &object.object_kind {
                ObjectKind::Unsupported(kind) => Some((
                    RejectCode::UnsupportedObject,
                    format!("unsupported installed object type `{kind}`"),
                )),
                ObjectKind::Unavailable => Some((
                    RejectCode::UnsupportedObject,
                    "installed binding could not be forced".to_owned(),
                )),
                _ => None,
            },
        ];
        let s4 = (object.holds_s4 && !self.is_root(package)).then(|| {
            (
                RejectCode::ObjectSystem,
                "holds an S4 object, whose class or methods in a Linked package are not reproduced"
                    .to_owned(),
            )
        });
        for (code, message) in findings.into_iter().flatten().chain(s4) {
            self.diagnostic(
                node,
                package,
                Some(binding),
                code,
                format!("{subject}{message}"),
                None,
            );
        }
    }

    fn require_member_closures(
        &self,
        node: NodeId,
        id: PackageId,
        image: &PackageImage,
        owner: &SourceKey,
        object: &ObjectImage,
    ) -> Result<()> {
        for environment in crate::package::reachable_environment_labels(image, [object]) {
            let EnvironmentLabel::Namespace(name) = environment else {
                continue;
            };
            if name == "base" || name == self.packages.name(id) {
                continue;
            }
            let Some(package) = self.packages.resolve(&name)? else {
                self.record_missing_package(
                    node,
                    id,
                    &name,
                    EdgeKind::ClosureExecution,
                    "retained object refers to this namespace",
                    None,
                );
                continue;
            };
            self.require(
                node,
                Need::Activation { package },
                EdgeKind::ClosureExecution,
                "retained object refers to this namespace",
            );
        }
        let environments = object
            .environment
            .iter()
            .filter(|_| object.object_kind == ObjectKind::Environment)
            .chain(
                object
                    .embedded_environments
                    .iter()
                    .map(|reference| &reference.environment),
            );
        for environment in environments {
            if let EnvironmentLabel::Namespace(name) = environment
                && name != "base"
                && self
                    .packages
                    .resolve(name)?
                    .is_some_and(|package| !self.packages.is_external(package))
            {
                self.diagnostic(
                    node,
                    id,
                    Some(&owner.to_string()),
                    RejectCode::UnsupportedObject,
                    format!("retained namespace object `{name}` has no established consumer"),
                    None,
                );
            }
            if let Some(private) = image.private_environment(environment) {
                for binding in private.bindings.keys() {
                    self.require(
                        node,
                        Need::PrivateBinding {
                            package: id,
                            environment: environment.clone(),
                            binding: binding.clone(),
                        },
                        EdgeKind::ClosureExecution,
                        "a retained environment exposes its installed bindings",
                    );
                }
            }
        }
        for closure in &object.embedded_closures {
            let need = Need::ClosureExecution {
                package: id,
                owner: owner.clone(),
                path: closure.path.clone(),
                enclosure: closure.environment.clone(),
            };
            self.require(
                node,
                need,
                EdgeKind::ClosureExecution,
                "a retained value holds an executable closure",
            );
        }
        Ok(())
    }

    pub(super) fn process_private_binding(
        &self,
        id: PackageId,
        environment: &EnvironmentLabel,
        binding: &BindingName,
    ) -> Result<()> {
        let node = self.need_node(&Need::PrivateBinding {
            package: id,
            environment: environment.clone(),
            binding: binding.clone(),
        });
        if self.packages.is_external(id) {
            self.external.lock().insert(id);
            return Ok(());
        }
        let image = self.image(id)?;
        let Some(binding_image) = image.private_binding(environment, binding) else {
            self.diagnostic(
                node,
                id,
                Some(binding),
                RejectCode::UnresolvedBinding,
                format!("private environment `{environment}` has no binding `{binding}`"),
                None,
            );
            return Ok(());
        };
        self.diagnose_object(
            ObjectSite {
                node,
                package: id,
                binding,
                private: Some(environment),
            },
            &binding_image.object,
        );
        self.observe_object_classes(node, &image, &binding_image.object);
        self.retain_primitive_dispatch(node, id, binding, &binding_image.object)?;
        self.require_member_closures(
            node,
            id,
            &image,
            &SourceKey::private(environment.clone(), binding.clone()),
            &binding_image.object,
        )?;
        if let Some(closure) = &binding_image.object.closure {
            let key = SourceKey::private(environment.clone(), binding.clone());
            self.analyze_closure(&ClosureSite {
                node,
                package: id,
                image: &image,
                owner: &key,
                key: &key,
                closure,
            })?;
        }
        Ok(())
    }

    pub(super) fn process_facts(&self, site: ParsedSite<'_>, parsed: &ParsedRFile) -> Result<()> {
        self.report_semantic_issues(site, parsed);
        for expression in &parsed.expressions {
            self.register_active_bindings(site, expression)?;
            self.register_stored_functions(site, expression)?;
            self.register_member_calls(site, expression)?;
            self.process_package_refs(site, expression)?;
            for call in &expression.calls {
                if self.guards_active(site, &call.guards, &call.span.in_source(site.source))? {
                    self.resolved_call(
                        site.source,
                        site.package,
                        site.image,
                        site.lexical_environment,
                        call,
                    )?;
                }
            }
            self.process_references(site, parsed, expression)?;
            for write in &expression.slot_writes {
                self.observe_class_use(FunctionUse {
                    node: site.node,
                    package: site.package,
                    binding: Some(site.binding.into()),
                    function: Some("slot<-".into()),
                    span: Some(write.in_source(site.source)),
                });
            }
            self.retain_quoted_names(site, &expression.quoted_names)?;
            self.process_glue_texts(site, expression)?;
            for resource in &expression.resource_refs {
                if !self.guards_active(
                    site,
                    &resource.guards,
                    &resource.span.in_source(site.source),
                )? {
                    continue;
                }
                self.resource_access(site, parsed, expression, resource)?;
            }
            self.process_calls(site, parsed, expression)?;
            self.process_declared_callable_calls(site, parsed, expression)?;
            self.process_namespace_info_reads(site, parsed, expression);
            self.process_namespace_uses(site, parsed, expression);
            self.process_effects(site, expression)?;
        }
        Ok(())
    }

    fn report_semantic_issues(&self, site: ParsedSite<'_>, parsed: &ParsedRFile) {
        for issue in &parsed.issues {
            let code = match issue.kind {
                SemanticIssueKind::UnsupportedControl => RejectCode::SemanticAmbiguity,
                SemanticIssueKind::AmbiguousEffect => RejectCode::SemanticAmbiguity,
                SemanticIssueKind::AmbiguousAttachOrder => RejectCode::SemanticAmbiguity,
                SemanticIssueKind::UninstalledPackage => RejectCode::MissingDependency,
                SemanticIssueKind::SourceCycle => RejectCode::SemanticAmbiguity,
                SemanticIssueKind::InvalidDeclaration => RejectCode::InvalidDeclaration,
            };
            self.diagnostic(
                site.node,
                site.package,
                Some(site.binding),
                code,
                issue.message.clone(),
                issue.span.map(|range| range.in_source(site.source)),
            );
        }
    }

    fn register_active_bindings(
        &self,
        site: ParsedSite<'_>,
        expression: &ParsedExpression,
    ) -> Result<()> {
        for active in &expression.active_bindings {
            if site.binding != ".onLoad" || !active.certain {
                continue;
            }
            if !self.guards_active(site, &active.guards, &active.span.in_source(site.source))? {
                continue;
            }
            if self.active_binding_targets_current_namespace(
                site.package,
                site.image,
                site.lexical_environment,
                active,
            )? {
                self.loaded(site.package)?
                    .namespace
                    .lock()
                    .add_binding(active.name.clone().into());
            }
        }
        Ok(())
    }

    pub(super) fn retain_quoted_names(
        &self,
        site: ParsedSite<'_>,
        names: &[QuotedName],
    ) -> Result<()> {
        for quoted in names {
            let span = quoted.span.in_source(site.source);
            let Some(name) = &quoted.package else {
                self.retain_mentioned_name(site, &quoted.name, &span)?;
                continue;
            };
            if name.as_str() == "base"
                || (self.package_is_optional_only(site.package, name)?
                    && !self.optional_package_selected(name))
            {
                continue;
            }
            let Some(package) = self.packages.resolve(name)? else {
                continue;
            };
            match self.packages.role(package) {
                PackageRole::Root if package == site.package => {
                    self.retain_mentioned_name(site, &quoted.name, &span)?;
                }
                PackageRole::Root => {}
                PackageRole::External => {
                    self.external.lock().insert(package);
                }
                PackageRole::Linked => self.diagnostic(
                    site.node,
                    site.package,
                    Some(site.binding),
                    RejectCode::DynamicLookup,
                    format!(
                        "quoted code names `{name}::{}`, and `{name}` is linked, so evaluating that code would need the original package",
                        quoted.name
                    ),
                    Some(span),
                ),
            }
        }
        Ok(())
    }

    fn register_stored_functions(
        &self,
        site: ParsedSite<'_>,
        expression: &ParsedExpression,
    ) -> Result<()> {
        for call in &expression.calls {
            let (formals, target): (&[&str], &str) = match call.callee.as_str() {
                "makeActiveBinding" => (&["sym", "fun", "env"], "fun"),
                "addTaskCallback" => (&["f", "data", "name"], "f"),
                "registerS3method" => (&["genname", "class", "method", "envir"], "method"),
                _ => continue,
            };
            let Some(argument) = matched_arg_index(call, formals, target)
                .and_then(|index| call.arguments.get(index))
            else {
                continue;
            };
            let Some(range) = argument.span.filter(|_| {
                argument.is_function_literal || matches!(argument.value, Some(StaticArg::Symbol(_)))
            }) else {
                continue;
            };
            if !self.call_resolves_definitely_to_base(
                site.source,
                site.package,
                site.image,
                site.lexical_environment,
                call,
            )? {
                continue;
            }
            let mut usage = StoredFunctionUse::Later;
            if target == "fun" {
                let Some(active) = expression
                    .active_bindings
                    .iter()
                    .find(|active| active.span == call.span)
                else {
                    continue;
                };
                if !self.active_binding_targets_current_namespace(
                    site.package,
                    site.image,
                    site.lexical_environment,
                    active,
                )? {
                    continue;
                }
                usage = StoredFunctionUse::ActiveBinding(site.package, active.name.as_str().into());
            }
            if target == "method" {
                let literal = |formal| match matched_static_arg(call, formals, formal) {
                    Some(StaticArg::String(value)) => Some(value),
                    _ => None,
                };
                let (Some(generic), Some(class)) = (literal("genname"), literal("class")) else {
                    continue;
                };
                usage = StoredFunctionUse::S3Method(S3Method::new(generic, class));
            }
            self.dependencies
                .lock()
                .store_function(range.in_source(site.source), usage);
        }
        Ok(())
    }

    fn register_member_calls(
        &self,
        site: ParsedSite<'_>,
        expression: &ParsedExpression,
    ) -> Result<()> {
        if registers_extraction_method(expression) {
            self.dependencies.lock().extract_members_dynamically();
        }
        for member_call in &expression.member_calls {
            let Some(reference) = expression.references.iter().find(|reference| {
                reference.span == member_call.receiver && reference.kind == NameRefKind::External
            }) else {
                continue;
            };
            let span = reference.span.in_source(site.source);
            if !self.guards_active(site, &reference.guards, &span)? {
                continue;
            }
            let extracts_with_base = match expression
                .calls
                .iter()
                .find(|call| call.id() == member_call.accessor)
            {
                Some(accessor) => self.call_resolves_definitely_to_base(
                    site.source,
                    site.package,
                    site.image,
                    site.lexical_environment,
                    accessor,
                )?,
                None => false,
            };
            if !extracts_with_base {
                continue;
            }
            let resolved = self.resolve_lexical_name(
                site.package,
                site.image,
                site.lexical_environment,
                &reference.name,
            )?;
            let (package, owner, receiver) = match resolved {
                Resolution::Static(
                    BindingTarget::Namespace { package, binding }
                    | BindingTarget::Imported { package, binding },
                ) => (
                    package,
                    SourceKey::Binding(binding.clone()),
                    Need::Binding { package, binding },
                ),
                Resolution::Static(BindingTarget::Private {
                    package,
                    environment,
                    binding,
                }) => (
                    package,
                    SourceKey::private(environment.clone(), binding.clone()),
                    Need::PrivateBinding {
                        package,
                        environment,
                        binding,
                    },
                ),
                _ => continue,
            };
            if self.packages.is_external(package) {
                continue;
            }
            let image = match &receiver {
                Need::Binding { binding, .. } => {
                    self.binding_image(package, binding, Counter::BindingLoadProcess)?
                }
                _ => self.image(package)?,
            };
            let object = match &receiver {
                Need::Binding { binding, .. } => {
                    image.binding(binding).map(|binding| &binding.object)
                }
                Need::PrivateBinding {
                    environment,
                    binding,
                    ..
                } => image
                    .private_binding(environment, binding)
                    .map(|binding| &binding.object),
                _ => None,
            };
            let Some((object, closures)) = object.and_then(|object| {
                Some((object, object.closures_run_by_calling(&member_call.member)?))
            }) else {
                continue;
            };
            let extraction_methods = if object.classes.is_empty() {
                Vec::new()
            } else {
                object
                    .classes
                    .iter()
                    .map(ToString::to_string)
                    .chain(std::iter::once("default".to_owned()))
                    .map(|class| {
                        BindingName::from(format!("{}.{class}", member_call.accessor.callee))
                    })
                    .collect::<Vec<_>>()
            };
            let mut has_lexical_method = !extraction_methods.is_empty()
                && (member_call.defines_accessor_method || exposes_own_frame(expression));
            for method in &extraction_methods {
                has_lexical_method |= !matches!(
                    self.resolve_lexical_name(
                        site.package,
                        site.image,
                        site.lexical_environment,
                        method,
                    )?,
                    Resolution::OpenDynamic(OpenReason::Unresolved(_))
                );
            }
            if has_lexical_method {
                continue;
            }
            let members = closures
                .into_iter()
                .map(|closure| {
                    self.need_node(&Need::ClosureExecution {
                        package,
                        owner: owner.clone(),
                        path: closure.path.clone(),
                        enclosure: closure.environment.clone(),
                    })
                })
                .collect();
            let receiver = self.need_node(&receiver);
            self.dependencies.lock().call_member(MemberExecution {
                caller: site.node,
                receiver,
                span,
                members,
                extraction_methods,
            });
        }
        Ok(())
    }

    fn process_references(
        &self,
        site: ParsedSite<'_>,
        parsed: &ParsedRFile,
        expression: &ParsedExpression,
    ) -> Result<()> {
        let _span = profile::span(Probe::ProcessReferences);
        let enclosure_known = !site.lexical_environment.is_unsupported();
        for reference in &expression.references {
            if reference.name == ".Options" {
                self.option_value(
                    site.node,
                    site.package,
                    Some(site.binding),
                    &reference.name,
                    &reference.span.in_source(site.source),
                );
            }
            if !self.guards_active(
                site,
                &reference.guards,
                &reference.span.in_source(site.source),
            )? {
                continue;
            }
            if expression.namespace_info_reads.iter().any(|read| {
                read.span == reference.span
                    && read.receiver == NamespaceInfoReceiver::Lexical
                    && (reproduces_namespace_info(read.field.as_deref())
                        || reads_import_records(read.field.as_deref()))
            }) {
                continue;
            }
            if site.package == self.root
                && reference.kind == NameRefKind::External
                && reference.name == ".__NAMESPACE__."
            {
                self.import_records_read(
                    ImportRecordsOf::Package(self.packages.name(site.package).as_str()),
                    "`.__NAMESPACE__.`",
                    site.node,
                    site.package,
                    site.binding,
                    reference.span.in_source(site.source),
                );
                continue;
            }
            if site.package == self.root
                && reference.kind == NameRefKind::External
                && super::namespace_use::changed_root_binding(&reference.name)
            {
                self.diagnostic(
                    site.node,
                    site.package,
                    Some(site.binding),
                    RejectCode::UnsupportedRootTransformation,
                    "observes generated Root support bindings",
                    Some(reference.span.in_source(site.source)),
                );
                continue;
            }
            let is_called = expression
                .calls
                .starting_at(reference.span.start)
                .any(|call| call.callee == reference.name.as_str());
            let named = self.resolve_lexical_name(
                site.package,
                site.image,
                site.lexical_environment,
                &reference.name,
            )?;
            let resolved = if is_called {
                self.resolve_function_name(
                    site.package,
                    site.image,
                    site.lexical_environment,
                    &reference.name,
                )?
            } else {
                named.clone()
            };
            if resolved != named {
                self.require_resolved(
                    site.node,
                    site.package,
                    Some(site.binding),
                    named,
                    reference.span.in_source(site.source),
                    ReferenceUse::Unrecorded,
                );
            }
            self.observe_value_classes(
                site,
                expression,
                &reference.name,
                &resolved,
                reference.span,
            );
            if matches!(resolved, Resolution::Static(BindingTarget::Base)) {
                self.observe_enclosure_use(site, expression, &reference.name, reference.span);
            }
            if reference.name == "environment<-"
                && matches!(resolved, Resolution::Static(BindingTarget::Base))
            {
                self.dynamic_names.lock().observe_creator(NameCreator {
                    node: site.node,
                    package: site.package,
                    binding: BindingName::from(site.binding),
                    operation: CreatorOperation::EnvironmentAssign,
                    name: CreatedName::Any,
                });
            }
            if (!enclosure_known
                || reference.kind != NameRefKind::External
                || site.holder == CodeHolder::StoredValue)
                && matches!(
                    &resolved,
                    Resolution::OpenDynamic(OpenReason::Unresolved(_))
                )
            {
                self.observe_class_use(FunctionUse {
                    node: site.node,
                    package: site.package,
                    binding: Some(site.binding.into()),
                    function: Some(reference.name.clone()),
                    span: Some(reference.span.in_source(site.source)),
                });
                continue;
            }
            if let Some(callable) = callable_target(&resolved)
                && !expression
                    .calls
                    .starting_at(reference.span.start)
                    .any(|call| {
                        call.qualification.is_none()
                            && call.callee.as_str() == reference.name.as_str()
                    })
            {
                let invocation =
                    self.base_apply_invocation(site, parsed, expression, &reference.span)?;
                self.record_use(callable, invocation)?;
            }
            if !expression
                .calls
                .starting_at(reference.span.start)
                .any(|call| call.callee.as_str() == reference.name.as_str())
                && !(reference.name == "parent.env"
                    && is_applied_to_elements(expression, reference.span))
            {
                self.evaluator_value(
                    site.node,
                    site.package,
                    Some(site.binding),
                    &resolved,
                    &reference.name,
                    &reference.span.in_source(site.source),
                );
            }
            self.require_resolved(
                site.node,
                site.package,
                Some(site.binding),
                resolved,
                reference.span.in_source(site.source),
                ReferenceUse::Recorded,
            );
        }
        Ok(())
    }

    fn observe_enclosure_use(
        &self,
        site: ParsedSite<'_>,
        expression: &ParsedExpression,
        name: &str,
        span: crate::syntax::TextRange,
    ) {
        let uses = match name {
            "topenv" | "parent.env" => true,
            "assign" => !expression
                .calls
                .starting_at(span.start)
                .any(|call| call.callee == "assign" && writes_only_its_environment(call)),
            _ => false,
        };
        if uses {
            self.dependencies.lock().read_enclosure(
                site.node,
                site.package,
                &span.in_source(site.source),
            );
        }
    }

    fn process_package_refs(
        &self,
        site: ParsedSite<'_>,
        expression: &ParsedExpression,
    ) -> Result<()> {
        for reference in &expression.package_refs {
            if !self.guards_active(
                site,
                &reference.guards,
                &reference.span.in_source(site.source),
            )? {
                continue;
            }
            if reference.package.as_str() == "base" {
                self.observe_enclosure_use(
                    site,
                    expression,
                    reference.symbol.as_str(),
                    reference.span,
                );
            }
            let direct = expression
                .calls
                .starting_at(reference.span.start)
                .any(|call| {
                    call.qualification.is_some()
                        && call.callee.as_str() == reference.symbol.as_str()
                });
            let text = self.access_text(site, expression, reference)?;
            self.namespace_access(
                site,
                reference,
                if direct {
                    ReferenceUse::Recorded
                } else {
                    ReferenceUse::Unrecorded
                },
                text,
            )?;
            let resolved = match self.program_package(site.package, &reference.package)? {
                Some(package) if !self.packages.is_external(package) => None,
                _ if reference.package.as_str() == "base" => {
                    Some(Resolution::Static(BindingTarget::Base))
                }
                _ => Some(Resolution::OpenDynamic(OpenReason::MissingPackage {
                    package: reference.package.clone(),
                    binding: None,
                })),
            };
            if let Some(resolved) = resolved {
                self.observe_value_classes(
                    site,
                    expression,
                    &reference.symbol,
                    &resolved,
                    reference.span,
                );
            }
            let platform_value = match reference.package.as_str() {
                "base" => Some(BindingTarget::Base),
                "methods" | "stats" | "utils" => {
                    self.packages.resolve(&reference.package)?.map(|package| {
                        BindingTarget::External {
                            package,
                            binding: reference.symbol.as_str().into(),
                        }
                    })
                }
                _ => None,
            };
            if !direct && let Some(target) = platform_value {
                self.evaluator_value(
                    site.node,
                    site.package,
                    Some(site.binding),
                    &Resolution::Static(target),
                    &reference.symbol,
                    &reference.span.in_source(site.source),
                );
            }
            if let Some(foreign) = self.program_package(site.package, &reference.package)?
                && !expression
                    .calls
                    .starting_at(reference.span.start)
                    .any(|call| call.qualification.is_some())
            {
                self.record_escape(CallableId {
                    package: foreign,
                    binding: reference.symbol.clone(),
                })?;
            }
        }
        Ok(())
    }

    fn process_calls(
        &self,
        site: ParsedSite<'_>,
        parsed: &ParsedRFile,
        expression: &ParsedExpression,
    ) -> Result<()> {
        let _span = profile::span(Probe::ProcessCalls);
        self.observe_environments(site, expression)?;
        for call in &expression.calls {
            if !self.guards_active(site, &call.guards, &call.span.in_source(site.source))? {
                continue;
            }
            if let Some(callable) = self.call_target(
                site.source,
                site.package,
                site.image,
                site.lexical_environment,
                call,
            )? {
                let invocation = self.invocation_of(site, parsed, expression, call, |_| true)?;
                self.record_use(callable, Some(invocation))?;
            }
            self.observe_call_classes(site, expression, call)?;
            self.retain_lexical_s3_methods(site, expression, call)?;
            if matches!(call.callee.as_str(), "UseMethod" | "NextMethod")
                && self
                    .resolved_call(
                        site.source,
                        site.package,
                        site.image,
                        site.lexical_environment,
                        call,
                    )?
                    .base()
            {
                self.s3_dispatch(site, parsed, Some(expression), call)?;
                continue;
            }
            self.semantic_call(site, parsed, expression, call)?;
        }
        Ok(())
    }

    fn process_namespace_info_reads(
        &self,
        site: ParsedSite<'_>,
        parsed: &ParsedRFile,
        expression: &ParsedExpression,
    ) {
        for read in &expression.namespace_info_reads {
            if reproduces_namespace_info(read.field.as_deref())
                || read.receiver == NamespaceInfoReceiver::Computed
                    && parsed.only_describes_errors(read.span)
            {
                continue;
            }
            if reads_import_records(read.field.as_deref()) {
                let own = self.packages.name(site.package);
                self.import_records_read(
                    match &read.receiver {
                        NamespaceInfoReceiver::Lexical => ImportRecordsOf::Package(own.as_str()),
                        NamespaceInfoReceiver::Namespace(name) => {
                            ImportRecordsOf::Package(name.as_str())
                        }
                        NamespaceInfoReceiver::Computed => ImportRecordsOf::Computed,
                    },
                    "`.__NAMESPACE__.`",
                    site.node,
                    site.package,
                    site.binding,
                    read.span.in_source(site.source),
                );
                continue;
            }
            let field = read.field.as_deref().unwrap_or("<whole>");
            match &read.receiver {
                NamespaceInfoReceiver::Lexical => {}
                NamespaceInfoReceiver::Namespace(name) => {
                    self.reflection.lock().linked_reads.push(LinkedRead {
                        name: name.as_str().into(),
                        observation: ProcessObservation {
                            node: site.node,
                            package: site.package,
                            binding: site.binding.to_owned(),
                            operation: format!("reads `.__NAMESPACE__.` field `{field}`, which the synthetic `{name}` namespace does not reproduce"),
                            span: read.span.in_source(site.source),
                        },
                    });
                }
                NamespaceInfoReceiver::Computed => {
                    self.reflection.lock().computed_namespace_info_reads.push(
                        super::reflection::ComputedNamespaceInfoRead {
                            node: site.node,
                            package: site.package,
                            binding: site.binding.into(),
                            field: field.into(),
                            span: read.span.in_source(site.source),
                        },
                    );
                }
            }
        }
    }

    fn process_namespace_uses(
        &self,
        site: ParsedSite<'_>,
        parsed: &ParsedRFile,
        expression: &ParsedExpression,
    ) {
        for usage in &expression.namespace_uses {
            if usage.target == StaticEnvironment::Unproved
                && !matches!(usage.operation, NamespaceUseKind::Write(_))
                && parsed.only_describes_errors(usage.span)
            {
                continue;
            }
            let declared_names = expression
                .calls
                .iter()
                .find(|call| call.id() == usage.producer)
                .and_then(|call| {
                    super::arguments::namespace_formal(&call.callee).and_then(|formal| {
                        super::arguments::declared_strings(parsed, call, &[formal], formal)
                    })
                })
                .map(|names| names.into_iter().map(Into::into).collect());
            self.reflection.lock().namespace_uses.push(
                super::reflection::NamespaceUseObservation {
                    source: site.source,
                    node: site.node,
                    owner: site.package,
                    binding: site.binding.into(),
                    environment: site.lexical_environment.clone(),
                    usage: usage.clone(),
                    declared_names,
                },
            );
        }
    }

    fn process_effects(&self, site: ParsedSite<'_>, expression: &ParsedExpression) -> Result<()> {
        let _span = profile::span(Probe::ProcessEffects);
        let enclosure_known = !site.lexical_environment.is_unsupported();
        for effect in &expression.effects {
            if !self.guards_active(site, &effect.guards, &effect.span.in_source(site.source))? {
                continue;
            }
            match effect.kind {
                SyntaxEffectKind::SuperAssignment => {
                    if !enclosure_known {
                        self.dynamic_names.lock().observe_creator(NameCreator {
                            node: site.node,
                            package: site.package,
                            binding: BindingName::from(site.binding),
                            operation: CreatorOperation::SuperAssign,
                            name: CreatedName::Any,
                        });
                        continue;
                    }
                    self.handle_superassignment(site, effect)?;
                }
                SyntaxEffectKind::IndirectPackageWrite
                | SyntaxEffectKind::UnsupportedAssignmentTarget => {
                    self.diagnostic(
                        site.node,
                        site.package,
                        Some(site.binding),
                        RejectCode::UnsupportedTopLevelEffect,
                        format!("unsupported R effect: {:?}", effect.kind),
                        Some(effect.span.in_source(site.source)),
                    );
                }
            }
        }
        Ok(())
    }

    pub(super) fn parsed_source(
        &self,
        id: PackageId,
        source_text: &Arc<str>,
        image: &PackageImage,
        lexical_environment: &EnvironmentLabel,
        request: ParseRequest<'_>,
    ) -> Result<Option<Arc<ParsedRFile>>> {
        let _span = profile::span(Probe::ParsedSource);
        let ParseRequest { source_key } = request;
        let key = (id, source_key.clone());
        if let Some(state) = self.parses.lock().state(&key) {
            profile::count(Counter::ParseMemoHits);
            return Ok(match state {
                ParseState::Parsed(parsed) => Some(Arc::clone(parsed)),
                ParseState::Blocked => None,
            });
        }
        profile::count(Counter::ParseMemoMisses);
        let Some(source) = self.admit_source(id, source_key, source_text)? else {
            return Ok(None);
        };
        let context = self.oak_parse_context(id, image, lexical_environment)?;
        match self.packages.parse_binding(source, source_text, context) {
            Ok(parsed) => {
                let parsed = Arc::new(parsed);
                self.parses.lock().store(key, Arc::clone(&parsed));
                Ok(Some(parsed))
            }
            Err(error) => {
                self.handle_air_rejection(id, source_key, &error)?;
                Ok(None)
            }
        }
    }

    pub(super) fn admit_source(
        &self,
        id: PackageId,
        source_key: &SourceKey,
        text: &Arc<str>,
    ) -> Result<Option<SourceId>> {
        let key = (id, source_key.clone());
        let owner_node = self.source_node(id, source_key);
        let owner = source_key;
        let source = self
            .parses
            .lock()
            .register(key.clone(), &self.packages.name(id), text);
        let CanonicalSyntax::Stable(shape) = self.packages.canonical_syntax(text)? else {
            self.diagnostic(
                owner_node,
                id,
                Some(&owner.to_string()),
                RejectCode::InvalidInstalledRepresentation,
                format!(
                    "target-R canonical source for {source_key} is not stable across parse/deparse"
                ),
                Some(Span::new(source, 0, text.len())),
            );
            self.parses.lock().block(key);
            return Ok(None);
        };
        self.parses.lock().record_shape(key, shape);
        Ok(Some(source))
    }

    fn source_node(&self, id: PackageId, key: &SourceKey) -> NodeId {
        match key {
            SourceKey::Binding(binding) => self.need_node(&Need::Binding {
                package: id,
                binding: binding.clone(),
            }),
            SourceKey::Private {
                environment,
                binding,
            } => self.need_node(&Need::PrivateBinding {
                package: id,
                environment: environment.clone(),
                binding: binding.clone(),
            }),
            SourceKey::Closure { owner, .. } => self.source_node(id, owner),
        }
    }

    pub(super) fn handle_air_rejection(
        &self,
        id: PackageId,
        source_key: &SourceKey,
        air_error: &str,
    ) -> Result<()> {
        let key = (id, source_key.clone());
        let owner_node = self.source_node(id, source_key);
        let owner = source_key;
        let (source_id, source_text) = self.parses.lock().registered(&key).ok_or_else(|| {
            Error::Analysis(format!(
                "missing virtual source for {}::{source_key}",
                self.packages.name(id)
            ))
        })?;
        let validation = self.packages.validate_syntax(source_text.as_ref())?;
        let span = Some(Span::new(source_id, 0, source_text.len()));
        match validation {
            SyntaxValidation::Accepted => self.diagnostic(
                owner_node,
                id,
                Some(&owner.to_string()),
                RejectCode::AirUnsupportedSyntax,
                format!(
                    "target R accepts {source_key}; Air {air_error}; analysis of this retained closure is conservatively blocked"
                ),
                span,
            ),
            SyntaxValidation::Rejected(r_error) => self.diagnostic(
                owner_node,
                id,
                Some(&owner.to_string()),
                RejectCode::InvalidInstalledRepresentation,
                format!(
                    "Air rejects generated source for {source_key} ({air_error}); target R also rejects it ({r_error})"
                ),
                span,
            ),
        }
        self.parses.lock().block(key);
        Ok(())
    }

    pub(super) fn ensure_on_load_analyzed(&self, id: PackageId) -> Result<()> {
        if self.packages.is_external(id) || !self.image(id)?.index.lifecycle.on_load {
            return Ok(());
        }

        self.analyze_on_load(id)
    }

    fn analyze_on_load(&self, id: PackageId) -> Result<()> {
        let lifecycle = Need::Lifecycle {
            package: id,
            hook: LifecycleHook::OnLoad,
        };
        let hook = Need::Binding {
            package: id,
            binding: ".onLoad".into(),
        };
        for need in [lifecycle, hook] {
            let key = WorkKey::Need(need.clone());
            match self.work.claim(&key) {
                Claim::Mine => {
                    let processed = match &need {
                        Need::Binding { package, binding } => {
                            self.process_binding(*package, binding)
                        }
                        Need::Lifecycle { package, hook } => {
                            self.process_lifecycle(*package, *hook);
                            Ok(())
                        }
                        _ => Ok(()),
                    };
                    self.work.release_claim(&key);
                    processed?;
                }
                Claim::AlreadyDone => {}
                Claim::Wait => self.work.wait_done(&key),
            }
        }
        Ok(())
    }

    fn active_binding_targets_current_namespace(
        &self,
        package: PackageId,
        image: &PackageImage,
        lexical_environment: &EnvironmentLabel,
        active: &ActiveBindingDef,
    ) -> Result<bool> {
        let expected = EnvironmentLabel::namespace(&self.packages.name(package));
        Ok(match &active.target {
            StaticEnvironment::Unproved | StaticEnvironment::TopLevel => false,
            StaticEnvironment::Namespace(name) => {
                name.as_str() == self.packages.name(package).as_str()
            }
            StaticEnvironment::Enclosure(sources) => {
                let [FunctionSource::Named(callable)] = &**sources else {
                    return Ok(false);
                };
                match self.declared_callable_resolution(
                    package,
                    image,
                    lexical_environment,
                    callable,
                )? {
                    Resolution::Static(BindingTarget::Namespace {
                        package: owner,
                        binding,
                    }) if owner == package => self
                        .packages
                        .binding_image(package, &binding)?
                        .binding(&binding)
                        .and_then(|binding| binding.object.closure.as_ref())
                        .is_some_and(|closure| closure.environment == expected),
                    Resolution::Static(BindingTarget::Private {
                        package: owner,
                        environment,
                        binding,
                    }) if owner == package => image
                        .private_binding(&environment, &binding)
                        .and_then(|binding| binding.object.closure.as_ref())
                        .is_some_and(|closure| closure.environment == expected),
                    _ => false,
                }
            }
        })
    }

    fn handle_superassignment(&self, site: ParsedSite<'_>, effect: &SyntaxEffect) -> Result<()> {
        let ParsedSite {
            source: source_id,
            node: from,
            package,
            image,
            binding,
            lexical_environment,
            holder: _,
        } = site;
        if let Some(value) = &effect.value_symbol
            && !is_r_constant(value)
        {
            let resolved = self.resolve_lexical_name(package, image, lexical_environment, value)?;
            self.require_resolved(
                from,
                package,
                Some(binding),
                resolved,
                effect.span.in_source(source_id),
                ReferenceUse::Unrecorded,
            );
        }

        if effect.target_enclosing_local {
            return Ok(());
        }

        let Some(target) = &effect.target else {
            self.diagnostic(
                from,
                package,
                Some(binding),
                RejectCode::EnvironmentMutation,
                "dynamic superassignment target cannot be resolved",
                Some(effect.span.in_source(source_id)),
            );
            return Ok(());
        };

        self.dynamic_names
            .lock()
            .observe_store(target.as_str().into());
        match self.resolve_lexical_name(package, image, lexical_environment, target)? {
            Resolution::Static(BindingTarget::Namespace {
                package: owner,
                binding: target_binding,
            }) => {
                if effect.value_may_be_text {
                    self.reflection.lock().replace_with_possible_text(
                        owner,
                        target_binding.clone(),
                        ProcessObservation {
                            node: from,
                            package,
                            binding: binding.to_owned(),
                            operation: format!("{target_binding} <<- ..."),
                            span: effect.span.in_source(source_id),
                        },
                    );
                }
                self.require_at(
                    from,
                    Need::Binding {
                        package: owner,
                        binding: target_binding.clone(),
                    },
                    EdgeKind::Effect,
                    format!("superassignment mutates enclosing binding `{target_binding}`"),
                    Some(effect.span.in_source(source_id)),
                );
            }
            Resolution::Static(BindingTarget::Private {
                package: owner,
                environment,
                binding: target_binding,
            }) => self.require_at(
                from,
                Need::PrivateBinding {
                    package: owner,
                    environment: environment.clone(),
                    binding: target_binding.clone(),
                },
                EdgeKind::Effect,
                format!(
                    "superassignment mutates private binding `{target_binding}` in {environment}"
                ),
                Some(effect.span.in_source(source_id)),
            ),
            Resolution::Static(BindingTarget::Base)
            | Resolution::OpenDynamic(OpenReason::Unresolved(_)) => {
                let span = effect.span.in_source(source_id);
                let observation = |operation| ProcessObservation {
                    node: from,
                    package,
                    binding: binding.to_owned(),
                    operation,
                    span: span.clone(),
                };
                let mut reflection = self.reflection.lock();
                reflection
                    .process_observations
                    .push(observation("<<-".to_owned()));
                reflection.writes_past_namespaces.push(WritePastNamespaces {
                    name: target.as_str().into(),
                    observation: observation(format!(
                        "superassignment target `{target}` is also a binding of a Linked package"
                    )),
                });
            }
            _ => self.diagnostic(
                from,
                package,
                Some(binding),
                RejectCode::EnvironmentMutation,
                format!(
                    "superassignment target `{target}` does not resolve to a mutable enclosing lexical/package/private binding"
                ),
                Some(effect.span.in_source(source_id)),
            ),
        }
        Ok(())
    }
}

fn exposes_own_frame(expression: &ParsedExpression) -> bool {
    expression
        .calls
        .iter()
        .any(|call| match call.callee.as_str() {
            "environment" => match call.arguments.first() {
                Some(argument) => {
                    !matches!(argument.value, Some(StaticArg::Symbol(_)))
                        || argument.binding.is_some()
                }
                None => true,
            },
            "as.environment" | "eval" | "evalq" | "local" | "parent.frame" | "pos.to.env"
            | "sys.frame" | "sys.frames" | "sys.function" | "with" | "within" => true,
            _ => false,
        })
}

fn registers_extraction_method(expression: &ParsedExpression) -> bool {
    let registers =
        |name: &str| matches!(name, "registerS3method" | "registerS3methods" | ".S3method");
    let extracts = |call: &CallSite| {
        let (formals, generic): (&[&str], &str) = match call.callee.as_str() {
            "registerS3method" => (&["genname", "class", "method", "envir"], "genname"),
            ".S3method" => (&["generic", "class", "method"], "generic"),
            _ => return true,
        };
        match matched_static_arg(call, formals, generic) {
            Some(StaticArg::String(generic)) => matches!(generic.as_str(), "$" | "[["),
            _ => true,
        }
    };
    let mentions = expression
        .references
        .iter()
        .map(|reference| (reference.name.as_str(), reference.span.start))
        .chain(
            expression
                .package_refs
                .iter()
                .map(|reference| (reference.symbol.as_str(), reference.span.start)),
        );
    mentions
        .filter(|(name, _)| registers(name))
        .any(|(name, start)| {
            expression
                .calls
                .starting_at(start)
                .find(|call| call.callee.as_str() == name)
                .is_none_or(extracts)
        })
}

fn is_r_constant(name: &str) -> bool {
    matches!(
        name,
        "NULL"
            | "TRUE"
            | "FALSE"
            | "NA"
            | "NaN"
            | "Inf"
            | "NA_integer_"
            | "NA_real_"
            | "NA_complex_"
            | "NA_character_"
    )
}

fn reproduces_namespace_info(field: Option<&str>) -> bool {
    matches!(field, Some("exports" | "spec" | "dynlibs" | "S3methods"))
}

fn reads_import_records(field: Option<&str>) -> bool {
    matches!(field, None | Some("imports"))
}

fn uses_own_frame(expression: &ParsedExpression) -> bool {
    expression.frame.is_some_and(|frame| {
        frame.defines_names
            || expression.calls.iter().any(|call| {
                call.scope == frame.scope
                    && matches!(
                        call.callee.as_str(),
                        "assign"
                            | "delayedAssign"
                            | "environment"
                            | "makeActiveBinding"
                            | "match.call"
                            | "nargs"
                            | "on.exit"
                            | "parent.frame"
                            | "return"
                            | "sys.call"
                            | "sys.frame"
                            | "sys.frames"
                            | "sys.function"
                    )
            })
    })
}

fn is_applied_to_elements(expression: &ParsedExpression, function: TextRange) -> bool {
    expression.calls.iter().any(|call| {
        looks_up_functions(&call.callee)
            && !matches!(call.callee.as_str(), "do.call" | "match.fun")
            && call
                .arguments
                .iter()
                .any(|argument| argument.span == Some(function))
    })
}

pub(super) fn writes_only_its_environment(call: &CallSite) -> bool {
    const FORMALS: &[&str] = &["x", "value", "pos", "envir", "inherits", "immediate"];
    let passes_dots = call.arguments.iter().any(|argument| {
        matches!(&argument.value, Some(StaticArg::Symbol(name)) if name.as_str() == "...")
    });
    !passes_dots
        && match matched_arg_index(call, FORMALS, "inherits") {
            Some(index) => matches!(call.static_arg(index), Some(StaticArg::Logical(false))),
            None => call.arguments.len() < 5,
        }
}
