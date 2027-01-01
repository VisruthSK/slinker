use super::arguments::{
    affects_or_reads_the_session, assigns_into_the_global_environment, attached_provider,
    builds_code_from_unread_names, call_affects_or_reads_the_session, declared_callables,
    declared_strings, default_function, evaluates_its_arguments, has_call_rules, matched_arg_index,
    matched_static_arg, namespace_formal, only_package_argument, queries_the_library_or_session,
    reflective_name_formals, returns_a_namespace, static_package_arg, static_string_arg,
    takes_a_function, takes_a_package_name,
};
use super::caller_frames::CallTarget;
use super::declared_code::evaluates_declared_code;
use super::discovery::Discovered;
use super::dynamic_names::{CreatedName, CreatorOperation, NameCreator};
use super::invocation::{FunctionObligation, HeldFunction};
use super::process::writes_only_its_environment;
use super::reflection::{ImportRecordsOf, LinkedRead, ProcessObservation};
use super::relocation::{NamespaceCall, PendingRelocation, SyntaxObservation};
use super::resolution::{BindingTarget, OpenReason, ReferenceUse, Resolution};
use super::s3::CallableId;
use super::s3::DispatchOwner;
use super::s4::FunctionUse;
use super::state::{AnalyzerState, Caller, NativeCallbackContext, ParsedSite, SettledProgram};
use crate::Result;
use crate::analysis::{EdgeKind, Need, NodeId, RejectCode};
use crate::ir::{NamespaceOperation, PackageQuestion};
use crate::package::BindingName;
use crate::package::EnvironmentLabel;
use crate::package::PackageRole;
use crate::package::{NativeSafety, PackageId, PackageImage, PackageProvider};
use crate::syntax::{
    CallSite, CalledFunction, FunctionOrigin, ParsedExpression, ParsedRFile, Span, StaticArg,
};

impl<P: PackageProvider> AnalyzerState<P> {
    fn namespace_info_query(
        &self,
        caller @ Caller {
            source: _,
            node: from,
            package: current,
            binding,
        }: Caller<'_>,
        call: &CallSite,
    ) -> Result<()> {
        let field = match matched_static_arg(call, &["ns", "which"], "which") {
            Some(StaticArg::String(field)) => Some(field.as_str()),
            _ => None,
        };
        if matches!(field, None | Some("imports")) {
            self.import_records_argument(caller, call, &["ns", "which"]);
        }
        if field != Some("path") {
            return self.namespace_argument(caller, call, &["ns", "which"], "ns");
        }
        match matched_static_arg(call, &["ns", "which"], "ns") {
            Some(StaticArg::String(name)) => {
                self.reflection.lock().linked_reads.push(LinkedRead {
                    name: name.as_str().into(),
                    observation: ProcessObservation {
                        node: from,
                        package: current,
                        binding: binding.to_owned(),
                        operation: format!("{}() reads the installed path, which the synthetic `{name}` namespace does not have", call.callee),
                        span: call.span.in_source(caller.source),
                    },
                });
            }
            _ => self.diagnostic(
                from,
                current,
                Some(binding),
                RejectCode::DynamicLookup,
                format!(
                    "{}() reads namespace metadata of a dynamic namespace",
                    call.callee
                ),
                Some(call.span.in_source(caller.source)),
            ),
        }
        Ok(())
    }

    fn import_records_argument(&self, caller: Caller<'_>, call: &CallSite, formals: &[&str]) {
        if let Some(StaticArg::String(name)) = matched_static_arg(call, formals, "ns") {
            self.import_records_read(
                ImportRecordsOf::Package(name.as_str()),
                &format!("{}()", call.callee),
                caller.node,
                caller.package,
                caller.binding,
                call.span.in_source(caller.source),
            );
        }
    }

    pub(super) fn import_records_read(
        &self,
        records: ImportRecordsOf<'_>,
        reader: &str,
        node: NodeId,
        package: PackageId,
        binding: &str,
        span: Span,
    ) {
        let (subject, linked) = match records {
            ImportRecordsOf::Package(name) => (
                format!("`{name}`"),
                (name != self.packages.name(self.root).as_str()).then_some(name),
            ),
            ImportRecordsOf::Computed => ("a computed namespace".to_owned(), None),
        };
        let observation = ProcessObservation {
            node,
            package,
            binding: binding.to_owned(),
            operation: format!(
                "{reader} can read the import records of {subject}. In the generated package they have one more entry than in the original, which keeps R's compiler from using base's or an installed package's version of an imported name, so the answer would differ"
            ),
            span,
        };
        match linked {
            Some(name) => self.reflection.lock().linked_reads.push(LinkedRead {
                name: name.into(),
                observation,
            }),
            None => self.block_observation(observation),
        }
    }

    fn namespace_argument(
        &self,
        caller @ Caller {
            source: _,
            node: from,
            package: current,
            ..
        }: Caller<'_>,
        call: &CallSite,
        formals: &[&str],
        target: &str,
    ) -> Result<()> {
        let Some(index) = matched_arg_index(call, formals, target) else {
            return Ok(());
        };
        let Some(StaticArg::String(name)) = call.static_arg(index) else {
            self.dynamic_package_name(caller, call);
            return Ok(());
        };
        let name = name.clone();
        if name.as_str() == self.packages.name(self.root).as_str() {
            let selector = match call.callee.as_str() {
                "getExportedValue" => Some("name"),
                "getFromNamespace" | "assignInNamespace" => Some("x"),
                _ => None,
            };
            if let Some(selector) = selector
                && !matches!(matched_static_arg(call, formals, selector), Some(StaticArg::String(binding)) if !super::namespace_use::changed_root_binding(binding))
            {
                self.diagnostic(from, current, Some(caller.binding), RejectCode::UnsupportedRootTransformation,
                    "Root namespace binding observation can reach generated support or the replaced load hook", Some(call.span.in_source(caller.source)));
                return Ok(());
            }
        }
        match self.discovered_package(caller.source, from, current, call, &name)? {
            Discovered::Linked(package) => {
                let selector = match call.callee.as_str() {
                    "getExportedValue" => Some("name"),
                    "getFromNamespace" | "assignInNamespace" => Some("x"),
                    _ => None,
                };
                if let Some(selector) = selector {
                    let Some(StaticArg::String(symbol)) =
                        matched_static_arg(call, formals, selector)
                    else {
                        self.diagnostic(
                            from,
                            current,
                            None,
                            RejectCode::DynamicLookup,
                            format!("{}() has an unproven namespace binding name", call.callee),
                            Some(call.span.in_source(caller.source)),
                        );
                        return Ok(());
                    };
                    let image = self.image(package)?;
                    let binding = if call.callee == "getExportedValue" {
                        image.index.exports.get(symbol.as_str()).cloned()
                    } else {
                        image
                            .index
                            .binding_names
                            .contains(symbol.as_str())
                            .then(|| BindingName::from(symbol.as_str()))
                    };
                    let Some(binding) = binding else {
                        self.diagnostic(from, current, None, RejectCode::DynamicLookup,
                            format!("{}() binding `{symbol}` is not established in the installed namespace", call.callee), Some(call.span.in_source(caller.source)));
                        return Ok(());
                    };
                    self.require_at(
                        from,
                        Need::Binding { package, binding },
                        EdgeKind::Discovery,
                        "a namespace query or write reaches its literal binding",
                        Some(call.span.in_source(caller.source)),
                    );
                }
                let Some(source) = call.arg_span(index).map(|r| r.in_source(caller.source)) else {
                    self.unrewritable_package_call(caller.source, from, current, call, &name);
                    return Ok(());
                };
                if package != current {
                    self.require_at(
                        from,
                        Need::Activation { package },
                        EdgeKind::Discovery,
                        format!("{}() names Linked `{name}`", call.callee),
                        Some(call.span.in_source(caller.source)),
                    );
                }
                self.relocations
                    .lock()
                    .push(PendingRelocation::NamespaceArgument { source, package });
            }
            Discovered::Missing => {
                self.missing_package_call(caller.source, from, current, call, &name);
            }
            Discovered::Settled | Discovered::Optional => {}
        }
        Ok(())
    }

    fn installed_package_query(
        &self,
        caller @ Caller {
            source: _,
            node: from,
            package: current,
            ..
        }: Caller<'_>,
        call: &CallSite,
        formals: &[&str],
        target: &str,
    ) -> Result<()> {
        let Some(index) = matched_arg_index(call, formals, target) else {
            return Ok(());
        };
        let Some(StaticArg::String(name)) = call.static_arg(index) else {
            self.dynamic_package_name(caller, call);
            return Ok(());
        };
        let name = name.clone();
        match self.discovered_package(caller.source, from, current, call, &name)? {
            Discovered::Linked(_) => {
                self.unrewritable_package_call(caller.source, from, current, call, &name);
            }
            Discovered::Missing => {
                self.missing_package_call(caller.source, from, current, call, &name);
            }
            Discovered::Settled | Discovered::Optional => {}
        }
        Ok(())
    }

    fn package_description(
        &self,
        caller @ Caller {
            source: _,
            node: from,
            package: current,
            ..
        }: Caller<'_>,
        call: &CallSite,
    ) -> Result<()> {
        let formals = ["pkg", "lib.loc", "fields", "drop", "encoding"];
        let Some(index) = matched_arg_index(call, &formals, "pkg") else {
            return Ok(());
        };
        let Some(StaticArg::String(name)) = call.static_arg(index) else {
            self.dynamic_package_name(caller, call);
            return Ok(());
        };
        let name = name.clone();
        match self.discovered_package(caller.source, from, current, call, &name)? {
            Discovered::Linked(package) => {
                match call.arg_span(index).map(|r| r.in_source(caller.source)) {
                    Some(source)
                        if only_package_argument(
                            call,
                            &formals,
                            "pkg",
                            &["fields", "drop", "encoding"],
                        ) =>
                    {
                        self.relocations
                            .lock()
                            .push(PendingRelocation::DescriptionArgument { source, package });
                    }
                    _ => self.unrewritable_package_call(caller.source, from, current, call, &name),
                }
            }
            Discovered::Missing => {
                self.missing_package_call(caller.source, from, current, call, &name);
            }
            Discovered::Settled | Discovered::Optional => {}
        }
        Ok(())
    }

    fn loaded_query(
        &self,
        caller @ Caller {
            source: _,
            node: from,
            package: current,
            ..
        }: Caller<'_>,
        call: &CallSite,
        name: &str,
    ) {
        self.reflection
            .lock()
            .loaded_queries
            .push(super::reflection::LoadedQuery {
                source: caller.source,
                node: from,
                owner: current,
                name: name.into(),
                call: call.clone(),
            });
    }

    pub(super) fn settle_linked_reads(&self, program: &SettledProgram) {
        let reads = std::mem::take(&mut self.reflection.lock().linked_reads);
        for read in reads {
            if program.linked(&read.name).is_some() {
                self.block_observation(read.observation);
            }
        }
        if program.links_packages() {
            let lookups = std::mem::take(&mut self.reflection.lock().unestablished_lookups);
            for lookup in lookups {
                self.block_observation(lookup);
            }
        }
    }

    pub(super) fn settle_writes_past_namespaces(&self, program: &SettledProgram) -> Result<()> {
        let writes = std::mem::take(&mut self.reflection.lock().writes_past_namespaces);
        let images = program
            .linked_packages()
            .map(|package| self.image(package))
            .collect::<Result<Vec<_>>>()?;
        for write in writes {
            if images
                .iter()
                .any(|image| image.index.binding_names.contains(&write.name))
            {
                self.block_observation(write.observation);
            }
        }
        Ok(())
    }

    fn block_observation(&self, observation: ProcessObservation) {
        self.diagnostic(
            observation.node,
            observation.package,
            Some(&observation.binding),
            RejectCode::UnsupportedRootTransformation,
            observation.operation,
            Some(observation.span),
        );
    }

    pub(super) fn settle_loaded_queries(&self, program: &SettledProgram) -> Result<()> {
        for observation in self.reflection.lock().take_raw_registry_observations() {
            self.diagnostic(
                observation.node,
                observation.package,
                Some(&observation.binding),
                RejectCode::UnsupportedRootTransformation,
                format!(
                    "raw {}() observation cannot preserve private activation and registration",
                    observation.operation
                ),
                Some(observation.span),
            );
        }
        let queries = std::mem::take(&mut self.reflection.lock().loaded_queries);
        for query in queries {
            let Some(package) = program.linked(&query.name) else {
                continue;
            };
            let image = self.image(query.owner)?;
            let valid_arguments = query.call.callee != "isNamespaceLoaded"
                || only_package_argument(&query.call, &["name"], "name", &[]);
            if !valid_arguments || !self.loaded_state_established(query.owner, &image, &query.name)
            {
                self.diagnostic(query.node, query.owner, None, RejectCode::DynamicLookup,
                    format!("loaded-state observation of Linked `{}` has no established original load boundary or argument contract", query.name), Some(query.call.span.in_source(query.source)));
                continue;
            }
            self.relocations
                .lock()
                .push(PendingRelocation::LoadedQuery {
                    source: query.call.span.in_source(query.source),
                    package,
                });
        }
        Ok(())
    }

    fn loaded_membership(
        &self,
        current: PackageId,
        image: &PackageImage,
        lexical_environment: &EnvironmentLabel,
        parsed: &ParsedRFile,
        call: &CallSite,
    ) -> Result<Option<String>> {
        let [first, second] = &*call.arguments else {
            return Ok(None);
        };
        let (Some(StaticArg::String(name)), None, None, Some(set)) =
            (&first.value, &first.name, &second.name, &second.span)
        else {
            return Ok(None);
        };
        let Some(nested) = parsed
            .expressions
            .iter()
            .flat_map(|expression| &expression.calls)
            .find(|nested| &nested.span == set)
        else {
            return Ok(None);
        };
        let fact =
            self.resolved_call(parsed.source, current, image, lexical_environment, nested)?;
        if fact.base()
            && fact.name().is_some_and(|name| name == "loadedNamespaces")
            && nested.arg_count() == 0
        {
            self.reflection
                .lock()
                .check_registry_use(set.in_source(parsed.source));
            Ok(Some(name.as_str().to_owned()))
        } else {
            Ok(None)
        }
    }

    fn rlang_call(
        &self,
        caller @ Caller {
            source: _,
            node: from,
            package: current,
            ..
        }: Caller<'_>,
        call: &CallSite,
    ) -> Result<CallTarget> {
        let (rewritable, formals, target) = match call.callee.as_str() {
            "ns_env" | "ns_imports_env" => {
                self.namespace_argument(caller, call, &["x"], "x")?;
                return Ok(CallTarget::Kept);
            }
            "ns_exports" => {
                self.namespace_argument(caller, call, &["ns"], "ns")?;
                return Ok(CallTarget::Kept);
            }
            "is_installed" => (&[][..], &["pkg", "...", "version", "compare"][..], "pkg"),
            "check_installed" => (
                &["reason", "call"][..],
                &[
                    "pkg", "reason", "...", "version", "compare", "action", "call",
                ][..],
                "pkg",
            ),
            _ => return Ok(CallTarget::Kept),
        };
        let Some(index) = matched_arg_index(call, formals, target) else {
            return Ok(CallTarget::Kept);
        };
        let Some(StaticArg::String(name)) = call.static_arg(index) else {
            self.dynamic_package_name(caller, call);
            return Ok(CallTarget::Kept);
        };
        let name = name.clone();
        let Some(package) = self.declared_linked_package(current, &name)? else {
            return Ok(CallTarget::Kept);
        };
        if !only_package_argument(call, formals, target, rewritable) {
            self.unrewritable_package_call(caller.source, from, current, call, &name);
            return Ok(CallTarget::Kept);
        }
        self.relocations
            .lock()
            .push(PendingRelocation::InstalledQuery {
                source: call.span.in_source(caller.source),
                package,
                check: call.callee == "check_installed",
            });
        Ok(CallTarget::Replaced)
    }

    fn declared_linked_package(&self, current: PackageId, name: &str) -> Result<Option<PackageId>> {
        if name == self.packages.name(current) {
            return Ok((!self.is_root(current)).then_some(current));
        }
        if !self.optional_package_selected(name) && !self.package_is_required(current, name)? {
            return Ok(None);
        }
        Ok(self
            .packages
            .resolve(name)?
            .filter(|package| self.packages.role(*package) == PackageRole::Linked))
    }

    fn utils_call(
        &self,
        caller @ Caller {
            source: _,
            node: from,
            package: current,
            ..
        }: Caller<'_>,
        call: &CallSite,
    ) -> Result<()> {
        match call.callee.as_str() {
            "packageVersion" => self.identity_query(caller.source, from, current, call, true),
            "packageDescription" => self.package_description(caller, call),
            "getFromNamespace" => {
                self.fetched_platform_value(
                    caller,
                    call,
                    &["x", "ns", "pos", "envir"],
                    ("ns", "x"),
                )?;
                self.namespace_argument(caller, call, &["x", "ns", "pos", "envir"], "ns")
            }
            "assignInNamespace" => {
                self.reflection.lock().observe_namespace_mutation(
                    super::reflection::NamespaceMutation {
                        source: caller.source,
                        node: from,
                        package: current,
                        binding: caller.binding.into(),
                        call: call.clone(),
                    },
                );
                self.namespace_argument(caller, call, &["x", "value", "ns", "pos", "envir"], "ns")
            }
            name if queries_the_library_or_session("utils", name) => {
                self.reflection.lock().observe_registry(ProcessObservation {
                    node: from,
                    package: current,
                    binding: caller.binding.into(),
                    operation: call.callee.as_str().into(),
                    span: call.span.in_source(caller.source),
                });
                Ok(())
            }
            "citation" => self.installed_package_query(caller, call, &["package"], "package"),
            "maintainer" => self.installed_package_query(caller, call, &["pkg"], "pkg"),
            "vignette" | "help" => {
                self.installed_package_query(caller, call, &["topic", "package"], "package")
            }
            "data" => self.data_call(caller, call),
            _ => Ok(()),
        }
    }

    fn reflective_lookup(
        &self,
        site: ParsedSite<'_>,
        parsed: &ParsedRFile,
        expression: &ParsedExpression,
        call: &CallSite,
        formals: &[&str],
        target: &str,
    ) -> Result<()> {
        let ParsedSite {
            source: _,
            node: from,
            package: current,
            image,
            binding,
            lexical_environment,
            holder: _,
        } = site;
        for usage in parsed
            .expressions
            .iter()
            .flat_map(|expression| &expression.namespace_uses)
        {
            if let crate::syntax::NamespaceUseKind::Argument { call: consumer, .. } =
                &usage.operation
                && consumer == &call.id()
                && self
                    .calls
                    .lock()
                    .get(&(site.source, usage.producer.clone()))
                    .is_some_and(|producer| producer.base())
            {
                return Ok(());
            }
        }
        if call.callee == "mget"
            && let Some(names) = self.literal_names(site, expression, call, formals, target)?
        {
            for name in names {
                self.retain_reflective_name(
                    from,
                    current,
                    image,
                    lexical_environment,
                    name,
                    &call.span.in_source(site.source),
                )?;
            }
            return Ok(());
        }
        let computed_environment = call
            .arguments
            .iter()
            .filter_map(|argument| argument.name.as_deref())
            .any(|name| matches!(name, "envir" | "pos" | "where" | "frame"))
            || call
                .arguments
                .iter()
                .filter(|argument| argument.name.is_none())
                .count()
                > 1
                && !takes_a_function(&call.callee);
        match (
            matched_static_arg(call, formals, target),
            declared_strings(parsed, call, formals, target),
        ) {
            (Some(StaticArg::String(name)), _) if !computed_environment => {
                let name = name.clone();
                self.retain_reflective_name(
                    from,
                    current,
                    image,
                    lexical_environment,
                    &name,
                    &call.span.in_source(site.source),
                )
            }
            (Some(StaticArg::Symbol(_)), Some(names)) if !computed_environment => {
                for name in names {
                    self.retain_reflective_name(
                        from,
                        current,
                        image,
                        lexical_environment,
                        &name,
                        &call.span.in_source(site.source),
                    )?;
                }
                Ok(())
            }
            (Some(StaticArg::Symbol(_)) | None, _)
                if takes_a_function(&call.callee)
                    && self.argument_is_known_function(
                        site,
                        parsed,
                        call,
                        matched_arg_index(call, formals, target),
                    )? =>
            {
                let held = matched_arg_index(call, formals, target)
                    .and_then(|index| call.arguments.get(index))
                    .filter(|argument| {
                        argument.binding.is_some()
                            || argument.value.is_none() && !argument.is_function_literal
                    });
                if let Some(argument) = held {
                    self.invocations.lock().hold_function(HeldFunction {
                        variable: argument.binding.as_ref().map(|local| local.name.clone()),
                        node: from,
                        package: current,
                        binding: binding.to_owned(),
                        callee: call.callee.clone(),
                        span: call.span.in_source(site.source),
                    });
                }
                Ok(())
            }
            (Some(StaticArg::Symbol(name)), _)
                if takes_a_function(&call.callee)
                    && let Some(formal) = self.own_formal(site, expression, name) =>
            {
                self.invocations
                    .lock()
                    .require_function(FunctionObligation {
                        node: from,
                        package: current,
                        formal,
                        callee: call.callee.clone(),
                        span: call.span.in_source(site.source),
                    });
                Ok(())
            }
            (Some(StaticArg::Symbol(_)) | None, _)
                if matches!(call.callee.as_str(), "exists" | "get" | "get0" | "mget")
                    && parsed.only_describes_errors(call.span) =>
            {
                Ok(())
            }
            _ => {
                self.diagnostic(
                    from,
                    current,
                    Some(binding),
                    RejectCode::DynamicLookup,
                    format!(
                        "{}() looks up a name that is not a static string in the calling scope",
                        call.callee
                    ),
                    Some(call.span.in_source(site.source)),
                );
                Ok(())
            }
        }
    }

    fn literal_names<'a>(
        &self,
        site: ParsedSite<'_>,
        expression: &'a ParsedExpression,
        call: &CallSite,
        formals: &[&str],
        target: &str,
    ) -> Result<Option<Vec<&'a str>>> {
        let Some(span) =
            matched_arg_index(call, formals, target).and_then(|index| call.arg_span(index))
        else {
            return Ok(None);
        };
        let Some(vector) = expression
            .calls
            .iter()
            .find(|candidate| candidate.callee == "c" && candidate.span == *span)
        else {
            return Ok(None);
        };
        if !self.call_resolves_definitely_to_base(
            site.source,
            site.package,
            site.image,
            site.lexical_environment,
            vector,
        )? {
            return Ok(None);
        }
        Ok(vector
            .arguments
            .iter()
            .map(|argument| match &argument.value {
                Some(StaticArg::String(name)) => Some(name.as_str()),
                _ => None,
            })
            .collect())
    }

    fn argument_is_known_function(
        &self,
        site: ParsedSite<'_>,
        parsed: &ParsedRFile,
        call: &CallSite,
        index: Option<usize>,
    ) -> Result<bool> {
        let Some(index) = index else {
            return Ok(default_function(&call.callee));
        };
        if declared_callables(parsed, call, index).is_some()
            || call.arguments[index].is_checked_function
        {
            return Ok(true);
        }
        let Some(functions) = call.arg_functions(index) else {
            return Ok(false);
        };
        for function in functions {
            if let FunctionOrigin::Named(callable) = function {
                let resolution = self.declared_callable_resolution(
                    site.package,
                    site.image,
                    site.lexical_environment,
                    callable,
                )?;
                if !self.resolves_to_function(&resolution, &callable.name)? {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    pub(super) fn resolves_to_function(&self, resolution: &Resolution, name: &str) -> Result<bool> {
        let (package, binding) = match resolution {
            Resolution::Static(BindingTarget::Base) => return Ok(self.is_plain_base_function(name)),
            Resolution::Static(BindingTarget::Private {
                package,
                environment,
                binding,
            }) => {
                return Ok(self
                    .image(*package)?
                    .private_binding(environment, binding)
                    .is_some_and(|binding| binding.object.is_function()));
            }
            Resolution::Static(BindingTarget::Namespace { package, binding }) => {
                return self.is_function_binding(*package, binding);
            }
            Resolution::Static(
                BindingTarget::Imported { package, binding }
                | BindingTarget::External { package, binding },
            ) => (*package, binding.clone()),
            _ => return Ok(false),
        };
        Ok(match self.defining_namespace(package, binding)? {
            Some(DispatchOwner::Base(binding)) => self.is_plain_base_function(&binding),
            Some(DispatchOwner::Package { package, binding }) => {
                self.is_function_binding(package, &binding)?
            }
            None => false,
        })
    }

    fn is_function_binding(&self, package: PackageId, name: &str) -> Result<bool> {
        let is_function = self
            .packages
            .binding_image(package, name)?
            .binding(name)
            .is_some_and(|binding| binding.object.is_function());
        if is_function {
            self.reflection
                .lock()
                .pass_function_by_value(package, name.into());
        }
        Ok(is_function)
    }

    fn is_plain_base_function(&self, name: &str) -> bool {
        self.packages.is_base_function(name) && !evaluates_its_arguments(name)
    }

    pub(super) fn retain_mentioned_name(
        &self,
        site: ParsedSite<'_>,
        name: &str,
        span: &Span,
    ) -> Result<()> {
        let resolved =
            self.resolve_lexical_name(site.package, site.image, site.lexical_environment, name)?;
        if matches!(resolved, Resolution::Static(_)) {
            self.require_resolved(
                site.node,
                site.package,
                Some(site.binding),
                resolved,
                span.clone(),
                ReferenceUse::Unrecorded,
            );
        }
        Ok(())
    }

    pub(super) fn evaluator_value(
        &self,
        from: NodeId,
        current: PackageId,
        binding: Option<&str>,
        resolved: &Resolution,
        name: &str,
        span: &Span,
    ) {
        if matches!(resolved, Resolution::Static(BindingTarget::Base)) {
            self.option_value(from, current, binding, name, span);
        }
        let (provider, name) = match resolved {
            Resolution::Static(BindingTarget::Base) => ("base".into(), name),
            Resolution::Static(BindingTarget::External { package, binding }) => {
                (self.packages.name(*package), binding.as_str())
            }
            Resolution::OpenDynamic(OpenReason::Unresolved(_)) => {
                let Some(provider) = attached_provider(name) else {
                    return;
                };
                (provider.into(), name)
            }
            _ => return,
        };
        let provider = provider.as_str();
        let observation = || ProcessObservation {
            node: from,
            package: current,
            binding: binding.unwrap_or(name).into(),
            operation: name.into(),
            span: span.clone(),
        };
        if affects_or_reads_the_session(provider, name)
            || provider == "base"
                && matches!(
                    name,
                    "<<-" | "assign" | "delayedAssign" | "list2env" | "makeActiveBinding"
                )
        {
            self.reflection
                .lock()
                .process_observations
                .push(observation());
        }
        if queries_the_library_or_session(provider, name) {
            self.reflection.lock().observe_registry(observation());
        }
        if takes_a_package_name(provider, name) {
            self.diagnostic(
                from,
                current,
                binding,
                RejectCode::DynamicPackageDiscovery,
                format!("{name}() is used as a value, so it can name a Linked package"),
                Some(span.clone()),
            );
        }
        if returns_a_namespace(provider, name) {
            self.diagnostic(
                from,
                current,
                binding,
                RejectCode::DynamicLookup,
                format!("{name}() is used as a value, so the namespace it returns is unknown"),
                Some(span.clone()),
            );
        }
        if provider == "base" && evaluates_its_arguments(name) {
            self.diagnostic(
                from,
                current,
                binding,
                RejectCode::DynamicLookup,
                format!("{name}() is used as a value, so what it evaluates is unknown"),
                Some(span.clone()),
            );
        }
    }

    fn fetched_platform_value(
        &self,
        caller: Caller<'_>,
        call: &CallSite,
        formals: &[&str],
        (namespace, name): (&str, &str),
    ) -> Result<()> {
        let (Some(StaticArg::String(namespace)), Some(StaticArg::String(name))) = (
            matched_static_arg(call, formals, namespace),
            matched_static_arg(call, formals, name),
        ) else {
            return Ok(());
        };
        let target = if namespace == "base" {
            BindingTarget::Base
        } else if let Some(package) = self.packages.resolve(namespace)? {
            BindingTarget::External {
                package,
                binding: name.as_str().into(),
            }
        } else {
            return Ok(());
        };
        if let BindingTarget::External { package, binding } = &target {
            self.observe_external_use(
                *package,
                FunctionUse {
                    node: caller.node,
                    package: caller.package,
                    binding: Some(caller.binding.into()),
                    function: Some(binding.clone()),
                    span: Some(call.span.in_source(caller.source)),
                },
            );
        }
        self.evaluator_value(
            caller.node,
            caller.package,
            Some(caller.binding),
            &Resolution::Static(target),
            name,
            &call.span.in_source(caller.source),
        );
        Ok(())
    }

    pub(super) fn retain_reflective_name(
        &self,
        from: NodeId,
        current: PackageId,
        image: &PackageImage,
        lexical_environment: &EnvironmentLabel,
        name: &str,
        span: &Span,
    ) -> Result<()> {
        if current == self.root && super::namespace_use::changed_root_binding(name) {
            self.diagnostic(
                from,
                current,
                None,
                RejectCode::UnsupportedRootTransformation,
                "observes generated Root support bindings",
                Some(span.clone()),
            );
            return Ok(());
        }
        let resolved = self.resolve_lexical_name(current, image, lexical_environment, name)?;
        if matches!(resolved, Resolution::OpenDynamic(OpenReason::Unresolved(_))) {
            return Ok(());
        }
        self.evaluator_value(from, current, None, &resolved, name, span);
        self.require_resolved(
            from,
            current,
            None,
            resolved,
            span.clone(),
            ReferenceUse::Unrecorded,
        );
        Ok(())
    }

    fn observe_syntax(&self, site: ParsedSite<'_>, call: &CallSite, reader: &str) {
        self.relocations.lock().observe(SyntaxObservation {
            node: site.node,
            package: site.package,
            span: call.span.in_source(site.source),
            callee: BindingName::from(reader),
        });
    }

    fn observe_held_syntax_readers(&self, site: ParsedSite<'_>, call: &CallSite) -> Result<()> {
        for function in call.callee_functions.iter().flatten() {
            let CalledFunction::Written(FunctionOrigin::Named(callable)) = function else {
                continue;
            };
            if !reads_syntax(&callable.name) {
                continue;
            }
            let resolution = self.declared_callable_resolution(
                site.package,
                site.image,
                site.lexical_environment,
                callable,
            )?;
            let is_base = match &resolution {
                Resolution::Static(BindingTarget::Base) => true,
                Resolution::Static(BindingTarget::External { package, .. }) => {
                    self.packages.name(*package) == "base"
                }
                _ => false,
            };
            if is_base {
                self.observe_syntax(site, call, &callable.name);
            }
        }
        Ok(())
    }

    fn observe_base_effects(
        &self,
        site: ParsedSite<'_>,
        parsed: &ParsedRFile,
        expression: &ParsedExpression,
        call: &CallSite,
    ) -> Result<()> {
        self.block_unreproduced_call(site, parsed, expression, call)?;
        let ParsedSite {
            node: from,
            package: current,
            binding,
            ..
        } = site;
        if let Some((operation, name)) = created_name(call) {
            self.dynamic_names.lock().observe_creator(NameCreator {
                node: site.node,
                package: current,
                binding: BindingName::from(binding),
                operation,
                name,
            });
        }
        if matches!(
            call.callee.as_str(),
            "assign" | "delayedAssign" | "makeActiveBinding" | "unlockBinding"
        ) {
            self.reflection.lock().observe_namespace_mutation(
                super::reflection::NamespaceMutation {
                    source: site.source,
                    node: from,
                    package: current,
                    binding: binding.into(),
                    call: call.clone(),
                },
            );
        }
        if call_affects_or_reads_the_session("base", &call.callee, call)
            || assigns_into_the_global_environment(&expression.calls, call)
            || call.callee == "assign" && !writes_only_its_environment(call)
        {
            self.reflection
                .lock()
                .process_observations
                .push(ProcessObservation {
                    node: from,
                    package: current,
                    binding: binding.into(),
                    operation: call.callee.as_str().into(),
                    span: call.span.in_source(site.source),
                });
        }
        Ok(())
    }

    fn is_slinker_semantic_callee(name: &str) -> bool {
        reflective_name_formals(name).is_some()
            || matches!(
                name,
                ".S3method"
                    | "as.function"
                    | "as.name"
                    | "as.symbol"
                    | "body<-"
                    | "call"
                    | "environment<-"
                    | "formals<-"
                    | "getNativeSymbolInfo"
                    | "list2env"
                    | "loadedNamespaces"
                    | "parent.env<-"
                    | "reg.finalizer"
                    | "registerNamespace"
                    | "unregisterNamespace"
                    | "library"
                    | "::"
                    | ":::"
                    | "eval"
                    | "evalq"
                    | "eval.parent"
                    | "Recall"
                    | "require"
                    | "requireNamespace"
                    | "loadNamespace"
                    | "getNamespace"
                    | "asNamespace"
                    | "packageVersion"
                    | "find.package"
                    | "system.file"
                    | "getNamespaceImports"
                    | "getNamespaceInfo"
                    | ".Call"
                    | ".External"
                    | ".External2"
                    | ".C"
                    | ".Fortran"
                    | "deparse"
                    | "substitute"
                    | "match.call"
                    | "isNamespaceLoaded"
                    | "getNamespaceExports"
                    | "getNamespaceName"
                    | "getNamespaceVersion"
                    | "getExportedValue"
                    | "attachNamespace"
                    | "unloadNamespace"
                    | "path.package"
                    | ".packages"
                    | "library.dynam"
                    | "setHook"
                    | "packageEvent"
                    | "makeActiveBinding"
                    | "environment"
                    | "UseMethod"
                    | "NextMethod"
            )
    }

    fn platform_call(
        &self,
        site: ParsedSite<'_>,
        parsed: &ParsedRFile,
        expression: &ParsedExpression,
        call: &CallSite,
        provider: &str,
        external_binding: &str,
    ) -> Result<()> {
        if call_affects_or_reads_the_session(provider, external_binding, call) {
            self.reflection
                .lock()
                .process_observations
                .push(ProcessObservation {
                    node: site.node,
                    package: site.package,
                    binding: site.binding.into(),
                    operation: external_binding.into(),
                    span: call.span.in_source(site.source),
                });
        }
        match provider {
            "utils"
                if external_binding == "packageVersion"
                    && static_string_arg(call).is_none()
                    && self.asked_while_running(site, call, PackageQuestion::Version) => {}
            "utils" => self.utils_call(site.caller(), call)?,
            "methods" if matches!(external_binding, "existsFunction" | "getFunction") => {
                self.reflective_lookup(
                    site,
                    parsed,
                    expression,
                    call,
                    if external_binding == "existsFunction" {
                        &["name", "generic.ok", "where"]
                    } else {
                        &["name", "generic", "mustFind", "where"]
                    },
                    "name",
                )?;
            }
            "stats" if matches!(external_binding, "as.formula" | "reformulate") => {
                self.diagnostic(
                    site.node,
                    site.package,
                    Some(site.binding),
                    RejectCode::SemanticAmbiguity,
                    format!("{external_binding}() can turn text into code"),
                    Some(call.span.in_source(site.source)),
                );
            }
            _ => {}
        }
        Ok(())
    }

    fn is_search_path_query_of_linked(&self, provider: &str, call: &CallSite) -> Result<bool> {
        let (formals, package): (&[&str], &str) = match (provider, call.callee.as_str()) {
            ("utils", "packageVersion" | "packageDescription") => (&["pkg"], "pkg"),
            ("utils", "getFromNamespace") => (&["x", "ns", "pos", "envir"], "ns"),
            _ => return Ok(false),
        };
        Ok(match matched_static_arg(call, formals, package) {
            Some(StaticArg::String(name)) => self
                .packages
                .resolve(name)?
                .is_some_and(|package| !self.packages.is_external(package)),
            _ => true,
        })
    }

    pub(super) fn semantic_call(
        &self,
        site: ParsedSite<'_>,
        parsed: &ParsedRFile,
        expression: &ParsedExpression,
        call: &CallSite,
    ) -> Result<()> {
        let fact = self.resolved_call(
            site.source,
            site.package,
            site.image,
            site.lexical_environment,
            call,
        )?;
        let mut canonical = call.clone();
        if let Some(name) = fact.name() {
            canonical.callee = name.as_str().into();
        }
        let call = &canonical;
        let caller = site.caller();
        let ParsedSite {
            source: _,
            node: from,
            package: current,
            image,
            binding,
            lexical_environment,
            holder: _,
        } = site;
        if matches!(
            fact.callee(),
            super::call::ResolvedCallee::Conditional(Resolution::Static(BindingTarget::Base))
        ) && Self::is_slinker_semantic_callee(&call.callee)
        {
            self.diagnostic(from, current, Some(binding), RejectCode::SemanticAmbiguity,
                format!("conditionally local callee `{}` can fall through to base; linker-specific effects are path-dependent", call.callee), Some(call.span.in_source(site.source)));
        }
        if matches!(fact.target(), Some(Resolution::Static(BindingTarget::Base))) {
            self.observe_base_effects(site, parsed, expression, call)?;
        }
        if matches!(fact.callee(), super::call::ResolvedCallee::Local) {
            self.observe_held_syntax_readers(site, call)?;
        }
        if !fact.base() {
            if let super::call::ResolvedCallee::Established {
                target:
                    Resolution::Static(BindingTarget::External {
                        package,
                        binding: external_binding,
                    }),
                ..
            } = fact.callee()
            {
                let provider = self.packages.name(*package);
                let target = if provider == "rlang" {
                    self.rlang_call(caller, call)?
                } else {
                    CallTarget::Kept
                };
                self.frame_uses.lock().record_call(
                    &call.span.in_source(site.source),
                    (*package, external_binding.clone()),
                    target,
                );
                self.platform_call(site, parsed, expression, call, &provider, external_binding)?;
            } else if self.is_search_path_data_call(
                site.source,
                current,
                image,
                lexical_environment,
                call,
            )? {
                self.data_call(caller, call)?;
            } else if matches!(
                fact.target(),
                Some(Resolution::OpenDynamic(OpenReason::Unresolved(_)))
            ) && let Some(provider) = attached_provider(&call.callee)
            {
                if self.is_search_path_query_of_linked(provider, call)? {
                    self.diagnostic(
                        from,
                        current,
                        Some(binding),
                        RejectCode::DynamicPackageDiscovery,
                        format!(
                            "{0}() is not imported, so slinker cannot direct it to a Linked package; import it or call {provider}::{0}()",
                            call.callee
                        ),
                        Some(call.span.in_source(site.source)),
                    );
                } else {
                    self.platform_call(site, parsed, expression, call, provider, &call.callee)?;
                }
            }
            return Ok(());
        }
        self.option_call(site, expression, call)?;
        if call.callee == ".S3method" && call.arg_count() == 2 {
            let formals = ["generic", "class", "method"];
            if let (Some(StaticArg::String(generic)), Some(StaticArg::String(class))) = (
                matched_static_arg(call, &formals, "generic"),
                matched_static_arg(call, &formals, "class"),
            ) {
                return self.retain_reflective_name(
                    from,
                    current,
                    image,
                    lexical_environment,
                    &format!("{generic}.{class}"),
                    &call.span.in_source(site.source),
                );
            }
        }
        if let Some((formals, target)) = reflective_name_formals(&call.callee) {
            return self.reflective_lookup(site, parsed, expression, call, formals, target);
        }
        match call.callee.as_str() {
            "Recall" => self.record_escape(CallableId {
                package: current,
                binding: binding.into(),
            })?,
            "eval" if evaluates_declared_code(parsed, expression, call) => {}
            "eval" | "eval.parent" => self.diagnostic(
                from, current, Some(binding), RejectCode::SemanticAmbiguity,
                format!("{}() executable code and environment are not established by the target frontend", call.callee),
                Some(call.span.in_source(site.source)),
            ),
            "call" | "as.name" | "as.symbol" => {
                let (formals, target): (&[&str], &str) = if call.callee == "call" {
                    (&["name"], "name")
                } else {
                    (&["x"], "x")
                };
                if let Some(StaticArg::String(name)) = matched_static_arg(call, formals, target) {
                    self.retain_mentioned_name(site, name, &call.span.in_source(site.source))?;
                }
            }
            "as.function" | "body<-" | "formals<-" => self.diagnostic(
                from, current, Some(binding), RejectCode::SemanticAmbiguity,
                format!("{}() builds a function from code that is not established statically", call.callee),
                Some(call.span.in_source(site.source)),
            ),
            "evalq" if call.arg_count() != 1 || matched_arg_index(call, &["expr", "envir", "enclos"], "expr") != Some(0) => self.diagnostic(
                from, current, Some(binding), RejectCode::SemanticAmbiguity,
                "evalq() with an unproven evaluation environment is unsupported",
                Some(call.span.in_source(site.source)),
            ),
            "environment<-" | "parent.env<-" | "list2env" | "reg.finalizer" | "registerNamespace" | "unregisterNamespace" => self.diagnostic(
                from, current, Some(binding), RejectCode::EnvironmentMutation,
                "runtime closure or environment construction is not established by the static profile",
                Some(call.span.in_source(site.source)),
            ),
            "library" | "require" => {
                self.attachment_call(site.source, from, current, call)?;
            }
            "requireNamespace"
                if static_string_arg(call).is_none()
                    && self.asked_while_running(site, call, PackageQuestion::CanBeLoaded) => {}
            "asNamespace"
                if static_string_arg(call).is_none()
                    && self.namespace_asked_while_running(site, parsed, call)? => {}
            "requireNamespace" => {
                self.namespace_operation(caller, parsed, call, NamespaceCall::Require)?;
            }
            "loadNamespace" => {
                self.namespace_operation(
                    caller,
                    parsed,
                    call,
                    NamespaceCall::Operation(NamespaceOperation::Load),
                )?;
            }
            "getNamespace" => {
                self.namespace_operation(
                    caller,
                    parsed,
                    call,
                    NamespaceCall::Operation(NamespaceOperation::Get),
                )?;
            }
            "asNamespace" => {
                self.namespace_operation(
                    caller,
                    parsed,
                    call,
                    NamespaceCall::Operation(NamespaceOperation::As),
                )?;
            }
            "::" | ":::" => self.diagnostic(
                from, current, Some(binding), RejectCode::DynamicLookup,
                format!("{}() is called as a function, so the package it reads is not established", call.callee),
                Some(call.span.in_source(site.source)),
            ),
            "getNamespaceImports" => {
                self.import_records_argument(caller, call, &["ns"]);
                self.namespace_argument(caller, call, &["ns"], "ns")?;
            }
            "getNamespaceInfo" => {
                self.namespace_info_query(caller, call)?;
            }
            "getExportedValue" => {
                self.fetched_platform_value(caller, call, &["ns", "name"], ("ns", "name"))?;
                self.namespace_argument(caller, call, &["ns", "name"], "ns")?;
            }
            "getNamespaceExports" | "getNamespaceName" | "getNamespaceVersion" => {
                self.namespace_argument(caller, call, &["ns"], "ns")?;
            }
            "loadedNamespaces" if parsed.only_describes_errors(call.span) => {}
            "loadedNamespaces" => self.reflection.lock().observe_registry(ProcessObservation {
                node: from, package: current, binding: binding.into(), operation: call.callee.as_str().into(), span: call.span.in_source(site.source),
            }),
            ".packages" => {
                let formals = &["all.available", "lib.loc"];
                if call.arg_count() > 0
                    && !matches!(
                        matched_static_arg(call, formals, "all.available"),
                        Some(StaticArg::Logical(false))
                    )
                {
                    self.reflection.lock().observe_registry(ProcessObservation {
                node: from, package: current, binding: binding.into(), operation: call.callee.as_str().into(), span: call.span.in_source(site.source),
            });
                }
            }
            "isNamespaceLoaded" => {
                let name = match matched_static_arg(call, &["name"], "name") {
                    Some(StaticArg::String(name)) => Some(name.clone()),
                    _ => None,
                };
                match name {
                    Some(name) => self.loaded_query(caller, call, &name),
                    None => self.dynamic_question(site, call, PackageQuestion::IsLoaded),
                }
            }
            "%in%" => {
                if let Some(name) =
                    self.loaded_membership(current, image, lexical_environment, parsed, call)?
                {
                    self.loaded_query(caller, call, &name);
                }
            }
            "attachNamespace" | "unloadNamespace" => {
                self.installed_package_query(caller, call, &["ns"], "ns")?;
            }
            "path.package" => {
                self.installed_package_query(caller, call, &["package"], "package")?;
            }
            "library.dynam" => {
                self.installed_package_query(caller, call, &["chname", "package"], "package")?;
            }
            "find.package" => self.identity_query(site.source, from, current, call, false)?,
            "UseMethod" | "NextMethod" => {
                self.s3_dispatch(site, parsed, None, call)?;
            }
            ".Call" | ".External" | ".External2" | ".C" | ".Fortran" => {
                self.native_call(site, parsed, call)?;
            }
            "getNativeSymbolInfo" if !self.is_root(current) => {
                self.linked_native_symbol_query(site.source, from, current, image, binding, call);
            }
            name if reads_syntax(name) => self.observe_syntax(site, call, name),
            _ => {}
        }
        Ok(())
    }

    fn block_unreproduced_call(
        &self,
        site: ParsedSite<'_>,
        parsed: &ParsedRFile,
        expression: &ParsedExpression,
        call: &CallSite,
    ) -> Result<()> {
        let (code, message) = match call.callee.as_str() {
            ".libPaths"
                if !self.is_root(site.package)
                    && call.arg_count() == 0
                    && !expression
                        .library_searches_after_unloaded
                        .contains(&call.span) =>
            {
                (
                    RejectCode::DynamicPackageDiscovery,
                    ".libPaths() lets Linked code look for packages whose installation is removed",
                )
            }
            "sys.function" if call.arg_count() > 0 && !parsed.only_describes_errors(call.span) => (
                RejectCode::SemanticAmbiguity,
                "sys.function() with a frame argument can call its caller with arguments no visible call passes",
            ),
            "do.call" if self.passes_unread_code(site, expression, call)? => (
                RejectCode::SemanticAmbiguity,
                "do.call() evaluates code in its argument list that slinker cannot read",
            ),
            _ => return Ok(()),
        };
        self.diagnostic(
            site.node,
            site.package,
            Some(site.binding),
            code,
            message,
            Some(call.span.in_source(site.source)),
        );
        Ok(())
    }

    fn passes_unread_code(
        &self,
        site: ParsedSite<'_>,
        expression: &ParsedExpression,
        call: &CallSite,
    ) -> Result<bool> {
        for element in code_arguments(expression, call) {
            if builds_code_from_unread_names(&expression.calls, element)
                || element.callee == "substitute" && !expression.parameters.is_empty()
                || expression
                    .quoted_local_calls
                    .iter()
                    .any(|local| element.span.contains_range(*local))
            {
                return Ok(true);
            }
            for quoted in &expression.quoted_names {
                if element.span.contains_range(quoted.span)
                    && self.quoted_function_has_call_rules(
                        site,
                        quoted
                            .package
                            .as_ref()
                            .map(crate::package::PackageName::as_str),
                        &quoted.name,
                    )?
                {
                    return Ok(true);
                }
            }
            for builder in &expression.calls {
                let formal = match builder.callee.as_str() {
                    "call" => "name",
                    "as.name" | "as.symbol" => "x",
                    _ => continue,
                };
                if element.span.contains_range(builder.span)
                    && let Some(StaticArg::String(name)) =
                        matched_static_arg(builder, &[formal], formal)
                    && self.quoted_function_has_call_rules(site, None, name)?
                {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn quoted_function_has_call_rules(
        &self,
        site: ParsedSite<'_>,
        package: Option<&str>,
        name: &str,
    ) -> Result<bool> {
        if let Some(package) = package {
            return match self.packages.resolve(package)? {
                Some(external)
                    if self.packages.is_external(external)
                        && !self.packages.is_platform(external) =>
                {
                    self.external_may_observe_caller(external, name)
                }
                _ => Ok(has_call_rules(package, name)),
            };
        }
        let resolved =
            self.resolve_lexical_name(site.package, site.image, site.lexical_environment, name)?;
        Ok(match resolved {
            Resolution::Static(BindingTarget::Base) => has_call_rules("base", name),
            Resolution::Static(BindingTarget::External { package, binding }) => {
                if self.packages.is_platform(package) {
                    has_call_rules(&self.packages.name(package), &binding)
                } else {
                    self.external_may_observe_caller(package, &binding)?
                }
            }
            Resolution::OpenDynamic(_) => ["methods", "stats", "utils"]
                .iter()
                .any(|package| has_call_rules(package, name)),
            _ => false,
        })
    }

    fn attachment_call(
        &self,
        source_id: crate::syntax::SourceId,
        from: NodeId,
        current: PackageId,
        call: &CallSite,
    ) -> Result<()> {
        let package = static_package_arg(call);
        if let Some(name) = package
            && self.package_is_optional_only(current, name)?
            && !self.optional_package_selected(name)
        {
            return Ok(());
        }
        self.diagnostic(
            from,
            current,
            None,
            RejectCode::PackageAttachmentUnsupported,
            match package {
                Some(name) => {
                    format!("search-path attachment of `{name}` is outside the current contract")
                }
                None => "dynamic package attachment is outside the current contract".into(),
            },
            Some(call.span.in_source(source_id)),
        );
        Ok(())
    }

    fn native_call(
        &self,
        site: ParsedSite<'_>,
        parsed: &ParsedRFile,
        call: &CallSite,
    ) -> Result<()> {
        let ParsedSite {
            source: _,
            node: from,
            package: current,
            image,
            binding,
            lexical_environment,
            holder: _,
        } = site;
        if let Some(component) =
            self.native_component_for_call(current, image, lexical_environment, call)?
        {
            self.require_at(
                from,
                Need::Native {
                    package: current,
                    component: component.clone(),
                },
                EdgeKind::Native,
                format!(
                    "reachable {} resolves its static native selector through `{component}`",
                    call.callee
                ),
                Some(call.span.in_source(site.source)),
            );
            if let Some(NativeSafety::Safe(facts)) = image
                .index
                .dynlibs
                .iter()
                .find(|native| native.name == component)
                .map(|native| &native.safety)
                && !facts.session_effects.is_empty()
            {
                self.reflection
                    .lock()
                    .process_observations
                    .push(ProcessObservation {
                        node: from,
                        package: current,
                        binding: binding.into(),
                        operation: format!(
                            "{} into compiled code that can use {}",
                            call.callee,
                            facts.session_effects.join(", ")
                        ),
                        span: call.span.in_source(site.source),
                    });
            }
            self.process_native_routine_callbacks(NativeCallbackContext {
                owner: from,
                package: current,
                image,
                binding,
                lexical_environment,
                component: &component,
                parsed,
                call,
            })?;
            if !self.is_root(current) {
                self.linked_native_selector(site.source, from, current, image, call, &component);
            }
        } else {
            self.diagnostic(
                from,
                current,
                None,
                RejectCode::UnknownNativeLookup,
                format!(
                    "{} native selector cannot be resolved to one registered package DLL",
                    call.callee
                ),
                Some(call.span.in_source(site.source)),
            );
        }
        Ok(())
    }

    fn namespace_operation(
        &self,
        caller @ Caller {
            source: _,
            node: from,
            package: current,
            binding,
        }: Caller<'_>,
        parsed: &ParsedRFile,
        call: &CallSite,
        operation: NamespaceCall,
    ) -> Result<()> {
        let literal = static_string_arg(call);
        let Some(name) = literal else {
            for usage in parsed
                .expressions
                .iter()
                .flat_map(|expression| &expression.namespace_uses)
            {
                if usage.producer != call.id() {
                    continue;
                }
                let crate::syntax::NamespaceUseKind::Argument { call: consumer, .. } =
                    &usage.operation
                else {
                    continue;
                };
                if let Some(fact) = self
                    .calls
                    .lock()
                    .get(&(caller.source, consumer.clone()))
                    .cloned()
                    && fact.base()
                    && fact.name().is_some_and(|name| name == "exists")
                    && matches!(
                        matched_static_arg(
                            fact.syntax(),
                            &["x", "where", "envir", "frame", "mode", "inherits"],
                            "inherits"
                        ),
                        Some(StaticArg::Logical(false))
                    )
                {
                    return Ok(());
                }
            }
            if let Some(names) = namespace_formal(&call.callee)
                .and_then(|formal| declared_strings(parsed, call, &[formal], formal))
            {
                for name in names {
                    self.declared_namespace_name(caller, call, operation, &name)?;
                }
                return Ok(());
            }
            if parsed.only_describes_errors(call.span) {
                return Ok(());
            }
            self.diagnostic(
                from,
                current,
                Some(binding),
                RejectCode::DynamicPackageDiscovery,
                format!("{}() with an unproven namespace name", call.callee),
                Some(call.span.in_source(caller.source)),
            );
            return Ok(());
        };
        self.namespace_operation_named(caller, call, operation, name)
    }

    fn namespace_operation_named(
        &self,
        caller @ Caller {
            source: _,
            node: from,
            package: current,
            ..
        }: Caller<'_>,
        call: &CallSite,
        operation: NamespaceCall,
        name: &str,
    ) -> Result<()> {
        let target = match self.discovered_package(caller.source, from, current, call, name)? {
            Discovered::Linked(target) => target,
            Discovered::Settled => return Ok(()),
            Discovered::Optional => {
                if operation == NamespaceCall::Require {
                    self.optional_availability_blocker(
                        caller,
                        name,
                        &call.span.in_source(caller.source),
                    );
                }
                return Ok(());
            }
            Discovered::Missing => {
                if !self.package_is_required(current, name)? {
                    self.undeclared_package_call(caller.source, from, current, call, name);
                } else if operation == NamespaceCall::Require {
                    self.relocations
                        .lock()
                        .push(PendingRelocation::RequireNamespace {
                            source: call.span.in_source(caller.source),
                            loaded: None,
                        });
                } else {
                    self.record_missing_package(
                        from,
                        current,
                        name,
                        EdgeKind::Discovery,
                        format!("{} requires unavailable namespace {name}", call.callee),
                        Some(call.span.in_source(caller.source)),
                    );
                }
                return Ok(());
            }
        };
        let (formals, rewritable) = operation.arguments();
        if !only_package_argument(call, formals, formals[0], rewritable) {
            self.diagnostic(
                from,
                current,
                None,
                RejectCode::UnsupportedRootTransformation,
                format!(
                    "{}() on Linked `{name}` passes arguments that its private namespace cannot honor",
                    call.callee
                ),
                Some(call.span.in_source(caller.source)),
            );
            return Ok(());
        }
        if target != current {
            self.require_at(
                from,
                Need::Activation { package: target },
                EdgeKind::Discovery,
                format!("{} names Linked `{name}`", call.callee),
                Some(call.span.in_source(caller.source)),
            );
        }
        self.relocations.lock().push(PendingRelocation::namespace(
            call.span.in_source(caller.source),
            target,
            operation,
        ));
        Ok(())
    }

    fn declared_namespace_name(
        &self,
        caller @ Caller {
            source: _,
            node: from,
            package: current,
            binding,
        }: Caller<'_>,
        call: &CallSite,
        operation: NamespaceCall,
        name: &str,
    ) -> Result<()> {
        let problem = match self.discovered_package(caller.source, from, current, call, name)? {
            Discovered::Settled => return Ok(()),
            Discovered::Optional if operation != NamespaceCall::Require => return Ok(()),
            Discovered::Missing if !self.package_is_required(current, name)? => {
                self.undeclared_package_call(caller.source, from, current, call, name);
                return Ok(());
            }
            Discovered::Missing if operation != NamespaceCall::Require => {
                self.record_missing_package(
                    from,
                    current,
                    name,
                    EdgeKind::Discovery,
                    format!("{} requires unavailable namespace {name}", call.callee),
                    Some(call.span.in_source(caller.source)),
                );
                return Ok(());
            }
            Discovered::Linked(_) => format!(
                "{}() can name Linked `{name}` through a declared computed value, which cannot be rewritten to its private namespace",
                call.callee
            ),
            Discovered::Optional | Discovered::Missing => format!(
                "{}() can name `{name}` through a declared computed value, whose installation slinker does not fix",
                call.callee
            ),
        };
        self.diagnostic(
            from,
            current,
            Some(binding),
            RejectCode::DynamicPackageDiscovery,
            problem,
            Some(call.span.in_source(caller.source)),
        );
        Ok(())
    }

    pub(super) fn call_resolves_definitely_to_base(
        &self,
        source_id: crate::syntax::SourceId,
        current: PackageId,
        image: &PackageImage,
        lexical_environment: &EnvironmentLabel,
        call: &CallSite,
    ) -> Result<bool> {
        Ok(self
            .resolved_call(source_id, current, image, lexical_environment, call)?
            .base())
    }

    fn identity_query(
        &self,
        source_id: crate::syntax::SourceId,
        from: NodeId,
        current: PackageId,
        call: &CallSite,
        version: bool,
    ) -> Result<()> {
        let Some(name) = static_string_arg(call) else {
            self.diagnostic(
                from,
                current,
                None,
                RejectCode::DynamicPackageDiscovery,
                "dynamic package identity query",
                Some(call.span.in_source(source_id)),
            );
            return Ok(());
        };
        let name = name.to_owned();
        let target = match self.discovered_package(source_id, from, current, call, &name)? {
            Discovered::Linked(target) => target,
            Discovered::Settled | Discovered::Optional => return Ok(()),
            Discovered::Missing => {
                self.record_missing_package(
                    from,
                    current,
                    &name,
                    EdgeKind::Discovery,
                    format!("{} requires unavailable package {name}", call.callee),
                    Some(call.span.in_source(source_id)),
                );
                return Ok(());
            }
        };
        if !version {
            self.diagnostic(
                from,
                current,
                None,
                RejectCode::UnsupportedRootTransformation,
                format!("find.package(\"{name}\") has no installed path once `{name}` is Linked"),
                Some(call.span.in_source(source_id)),
            );
        } else if !only_package_argument(call, &["pkg", "lib.loc"], "pkg", &[]) {
            self.diagnostic(
                from,
                current,
                None,
                RejectCode::UnsupportedRootTransformation,
                format!("packageVersion() on Linked `{name}` passes a library location"),
                Some(call.span.in_source(source_id)),
            );
        } else {
            self.relocations
                .lock()
                .push(PendingRelocation::PackageVersion {
                    source: call.span.in_source(source_id),
                    version: self.packages.identity(target).version,
                });
        }
        Ok(())
    }
}

pub(super) fn created_name(call: &CallSite) -> Option<(CreatorOperation, CreatedName)> {
    let (operation, formals, target): (_, &[&str], _) = match call.callee.as_str() {
        "assign" => (
            CreatorOperation::Assign,
            &["x", "value", "pos", "envir", "inherits", "immediate"],
            "x",
        ),
        "delayedAssign" => (
            CreatorOperation::DelayedAssign,
            &["x", "value", "eval.env", "assign.env"],
            "x",
        ),
        "makeActiveBinding" => (
            CreatorOperation::MakeActiveBinding,
            &["sym", "fun", "env"],
            "sym",
        ),
        "list2env" => return Some((CreatorOperation::List2env, CreatedName::Any)),
        _ => return None,
    };
    let name = match matched_static_arg(call, formals, target) {
        Some(StaticArg::String(name)) => CreatedName::Named(name.into()),
        Some(StaticArg::Symbol(_) | StaticArg::Logical(_)) | None => CreatedName::Any,
    };
    Some((operation, name))
}

fn code_arguments<'a>(expression: &'a ParsedExpression, call: &CallSite) -> Vec<&'a CallSite> {
    let formals = ["what", "args", "quote", "envir"];
    if matches!(
        matched_static_arg(call, &formals, "quote"),
        Some(StaticArg::Logical(true))
    ) {
        return Vec::new();
    }
    let mut pending = matched_arg_index(call, &formals, "args")
        .and_then(|index| call.arg_span(index))
        .and_then(|span| expression.calls.spanning(*span))
        .into_iter()
        .collect::<Vec<_>>();
    let mut code = Vec::new();
    while let Some(element) = pending.pop() {
        match element.callee.as_str() {
            "c" | "list" => pending.extend(
                element
                    .arguments
                    .iter()
                    .filter_map(|argument| expression.calls.spanning(argument.span?)),
            ),
            "as.call" | "as.name" | "as.symbol" | "bquote" | "call" | "expression" | "parse"
            | "quote" | "str2expression" | "str2lang" | "substitute" => {
                code.push(element);
            }
            _ => {}
        }
    }
    code
}

fn reads_syntax(name: &str) -> bool {
    matches!(name, "deparse" | "substitute" | "match.call")
}
