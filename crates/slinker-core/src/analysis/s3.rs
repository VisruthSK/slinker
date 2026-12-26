use super::arguments::{declared_strings, matched_arg_index, matched_static_arg};
use super::data_scripts::R_PACKAGES;
use super::invocation::{CalledValue, ClassDomain, Invocation, InvocationModel, OwnFormal};
use super::resolution::{BindingTarget, Resolution};
use super::state::{AnalyzerState, ParsedSite};
use crate::analysis::{EdgeKind, Need, NodeId, RejectCode, UnidentifiedCall};
use crate::metadata::required_runtime_relations;
use crate::package::EnvironmentLabel;
use crate::package::PackageImage;
use crate::package::{
    BindingName, ClassName, DispatchCallee, DispatchObservation, GenericName, ImportSpec,
    ObjectImage, PackageId, PackageProvider,
};
use crate::syntax::{CallId, CallSite, ParsedExpression, ParsedRFile, Span, StaticArg};
use crate::{Error, Result};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

#[cfg(test)]
#[path = "../../tests/unit/analysis/s3.rs"]
mod tests;

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) struct S3GenericKey {
    pub(super) package: PackageId,
    pub(super) name: GenericName,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) struct CallableId {
    pub(super) package: PackageId,
    pub(super) binding: BindingName,
}

#[derive(Clone, Debug, Default)]
struct S3Generic {
    sites: Vec<(NodeId, PackageId, Option<Span>)>,
    definitions: GenericDefinitions,
    dispatch: S3Dispatch,
}

#[derive(Clone, Debug)]
enum GenericDefinitions {
    Established(Vec<GenericDefinition>),
    Unestablished,
}

impl Default for GenericDefinitions {
    fn default() -> Self {
        Self::Established(Vec::new())
    }
}

impl GenericDefinitions {
    fn add(&mut self, definition: Option<GenericDefinition>) {
        match (&mut *self, definition) {
            (Self::Established(known), Some(definition)) => {
                if !known.contains(&definition) {
                    known.push(definition);
                }
            }
            (_, None) => *self = Self::Unestablished,
            (Self::Unestablished, Some(_)) => {}
        }
    }

    fn established(&self) -> &[GenericDefinition] {
        match self {
            Self::Established(definitions) => definitions,
            Self::Unestablished => &[],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct GenericDefinition {
    pub(super) callable: CallableId,
    pub(super) selector: String,
    pub(super) formals: Vec<String>,
}

pub(super) enum DispatchChange {
    Unchanged,
    Opened,
    Added { classes: BTreeSet<ClassName> },
}

#[derive(Default)]
enum DispatchUniverse {
    #[default]
    Classified,
    Unbounded {
        expanded: HashSet<(PackageId, usize)>,
    },
}

impl DispatchUniverse {
    fn open(&mut self) {
        if matches!(self, Self::Classified) {
            *self = Self::Unbounded {
                expanded: HashSet::new(),
            };
        }
    }

    fn expand(&mut self, package: PackageId, generics: usize) -> bool {
        match self {
            Self::Classified => false,
            Self::Unbounded { expanded } => expanded.insert((package, generics)),
        }
    }
}

fn is_method_of(binding: &str, generics: &HashSet<BindingName>) -> bool {
    binding
        .match_indices('.')
        .any(|(dot, _)| generics.contains(&binding[..dot]))
}

#[derive(Clone)]
struct CalleeSite {
    call: UnidentifiedCall,
    owner: PackageId,
    environment: EnvironmentLabel,
}

struct LexicalDispatchUse {
    site: CalleeSite,
    first: GenericName,
    rest: Vec<GenericName>,
}

#[derive(Default)]
pub(super) struct S3Model {
    generics: BTreeMap<S3GenericKey, S3Generic>,
    callable_generics: HashMap<CallableId, BTreeSet<S3GenericKey>>,
    closed_methods: HashSet<(PackageId, BindingName)>,
    retained: BTreeMap<GenericName, BTreeMap<(PackageId, BindingName), EdgeKind>>,
    next_method_calls: Vec<(NodeId, PackageId, String, Span)>,
    universe: DispatchUniverse,
    lexical_uses: Vec<LexicalDispatchUse>,
    parameter_calls: Vec<(CalleeSite, OwnFormal)>,
    returned_calls: Vec<(UnidentifiedCall, crate::syntax::SourceId, CallId)>,
    unidentified: HashSet<UnidentifiedCall>,
    kept_by_unidentified: HashSet<NodeId>,
}

impl S3Model {
    pub(super) fn into_unidentified(self) -> (HashSet<UnidentifiedCall>, HashSet<NodeId>) {
        (self.unidentified, self.kept_by_unidentified)
    }

    fn open(&mut self, call: UnidentifiedCall) {
        self.universe.open();
        self.unidentified.insert(call);
    }

    pub(super) fn requires_stability(&self, callable: &CallableId) -> bool {
        self.callable_generics.contains_key(callable)
    }
    fn observe_use_method(
        &mut self,
        key: &S3GenericKey,
        site: (NodeId, PackageId, Option<Span>),
        definition: Option<GenericDefinition>,
    ) -> Vec<((PackageId, BindingName), EdgeKind)> {
        if let Some(definition) = &definition {
            self.callable_generics
                .entry(definition.callable.clone())
                .or_default()
                .insert(key.clone());
        }
        let entry = self.generics.entry(key.clone()).or_default();
        entry.sites.push(site);
        entry.definitions.add(definition);
        self.retained
            .get(&key.name)
            .into_iter()
            .flatten()
            .map(|(method, kind)| (method.clone(), *kind))
            .collect()
    }

    fn retain(
        &mut self,
        generic: &str,
        methods: &BTreeMap<(PackageId, BindingName), EdgeKind>,
    ) -> BTreeSet<NodeId> {
        self.retained
            .entry(generic.into())
            .or_default()
            .extend(methods.iter().map(|(method, kind)| (method.clone(), *kind)));
        self.generics
            .iter()
            .filter(|(key, _)| key.name == generic)
            .flat_map(|(_, generic)| generic.sites.iter().map(|(node, _, _)| *node))
            .collect()
    }

    fn generics_of(&self, callable: &CallableId) -> BTreeSet<S3GenericKey> {
        self.callable_generics
            .get(callable)
            .cloned()
            .unwrap_or_default()
    }

    pub(super) fn methods_run_by_callables(&self) -> HashMap<CallableId, Vec<CallableId>> {
        self.callable_generics
            .iter()
            .map(|(callable, generics)| {
                let methods = generics
                    .iter()
                    .filter_map(|generic| self.retained.get(&generic.name))
                    .flat_map(BTreeMap::keys)
                    .map(|(package, binding)| CallableId {
                        package: *package,
                        binding: binding.clone(),
                    })
                    .collect();
                (callable.clone(), methods)
            })
            .collect()
    }

    fn callables_to_check(&self, key: &S3GenericKey) -> Vec<CallableId> {
        self.generics
            .get(key)
            .filter(|generic| generic.dispatch != S3Dispatch::Open)
            .into_iter()
            .flat_map(|generic| generic.definitions.established())
            .map(|definition| definition.callable.clone())
            .collect()
    }

    fn refresh(
        &mut self,
        key: &S3GenericKey,
        callable_is_external: bool,
        invocations: &InvocationModel,
    ) -> DispatchChange {
        let Some(generic) = self.generics.get_mut(key) else {
            return DispatchChange::Unchanged;
        };
        if generic.dispatch == S3Dispatch::Open {
            return DispatchChange::Unchanged;
        }
        let classes = match &generic.definitions {
            GenericDefinitions::Established(definitions)
                if matches!(self.universe, DispatchUniverse::Classified)
                    && !callable_is_external
                    && !definitions
                        .iter()
                        .any(|definition| invocations.coverage(&definition.callable).open()) =>
            {
                if definitions
                    .iter()
                    .all(|definition| invocations.coverage(&definition.callable).pending())
                {
                    return DispatchChange::Unchanged;
                }
                definitions
                    .iter()
                    .flat_map(|definition| {
                        invocations
                            .coverage(&definition.callable)
                            .invocations()
                            .map(move |invocation| selector_domain(invocation, definition))
                    })
                    .collect::<Option<Vec<_>>>()
            }
            _ => None,
        };
        let Some(classes) = classes else {
            generic.dispatch = S3Dispatch::Open;
            return DispatchChange::Opened;
        };
        let classes = classes
            .into_iter()
            .flatten()
            .flatten()
            .flat_map(|class| {
                let implicit = implicit_classes(&class);
                implicit
                    .iter()
                    .map(|class| (*class).to_owned())
                    .chain([class])
            })
            .chain(std::iter::once("default".to_owned()))
            .map(ClassName::from)
            .collect::<BTreeSet<_>>();
        let was_pending = generic.dispatch == S3Dispatch::Pending;
        let known = match &generic.dispatch {
            S3Dispatch::Classes(known) => known.clone(),
            S3Dispatch::Pending | S3Dispatch::Open => BTreeSet::new(),
        };
        let added = classes.difference(&known).cloned().collect::<BTreeSet<_>>();
        generic.dispatch = S3Dispatch::Classes(known.union(&classes).cloned().collect());
        if was_pending || !added.is_empty() {
            DispatchChange::Added { classes: added }
        } else {
            DispatchChange::Unchanged
        }
    }

    fn dispatches(&self) -> Vec<(GenericName, S3Dispatch)> {
        self.generics
            .iter()
            .map(|(key, generic)| (key.name.clone(), generic.dispatch.clone()))
            .collect()
    }

    pub(super) fn has_generics(&self) -> bool {
        !self.generics.is_empty()
    }

    pub(super) fn generics_reaching<'a>(
        &'a self,
        class: &'a str,
    ) -> impl Iterator<Item = &'a S3GenericKey> + 'a {
        self.generics
            .iter()
            .filter(move |(_, generic)| generic.dispatch.reaches(class))
            .map(|(key, _)| key)
    }

    pub(super) fn sites(&self, key: &S3GenericKey) -> &[(NodeId, PackageId, Option<Span>)] {
        self.generics
            .get(key)
            .map_or(&[], |generic| generic.sites.as_slice())
    }

    pub(super) fn take_next_method_calls(&mut self) -> Vec<(NodeId, PackageId, String, Span)> {
        std::mem::take(&mut self.next_method_calls)
    }

    pub(super) fn is_closed_method(&self, package: PackageId, binding: &str) -> bool {
        self.closed_methods
            .contains(&(package, BindingName::from(binding)))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum S3Dispatch {
    #[default]
    Pending,
    Classes(BTreeSet<ClassName>),
    Open,
}

impl S3Dispatch {
    pub(super) fn reaches(&self, class: &str) -> bool {
        match self {
            Self::Pending => false,
            Self::Classes(classes) => classes.contains(class),
            Self::Open => true,
        }
    }
}

impl<P: PackageProvider> AnalyzerState<P> {
    pub(super) fn settle_caller_coverage(&self) -> Result<bool> {
        self.settle_lexical_dispatch()?;
        self.expand_unclassified_dispatch()?;
        let (keys, callables) = {
            let model = self.s3.lock();
            (
                model.generics.keys().cloned().collect(),
                model.callable_generics.keys().cloned().collect::<Vec<_>>(),
            )
        };
        for callable in callables {
            let mut invocations = self.invocations.lock();
            if invocations.coverage(&callable).pending() {
                invocations.record_unclassified(callable);
            }
        }
        self.refresh_generics(keys)?;
        Ok(self.work.pending() != 0)
    }

    pub(super) fn open_dispatch(&self, call: UnidentifiedCall) {
        self.s3.lock().open(call);
    }

    fn expand_unclassified_dispatch(&self) -> Result<()> {
        if matches!(self.s3.lock().universe, DispatchUniverse::Classified) {
            return Ok(());
        }
        loop {
            let mut expanded = false;
            let generics = self.possible_generics()?;
            for package in self.retained_namespaces() {
                if !self.s3.lock().universe.expand(package, generics.len()) {
                    continue;
                }
                expanded = true;
                for (package, binding) in
                    self.selected_method_bindings(package, |name| name.contains('.'))?
                {
                    let is_root = self.is_root(package);
                    if !is_root && !is_method_of(&binding, &generics) {
                        continue;
                    }
                    self.s3
                        .lock()
                        .closed_methods
                        .insert((package, binding.clone()));
                    if !is_root {
                        let need = Need::Binding { package, binding };
                        let node = self.need_node(&need);
                        self.s3.lock().kept_by_unidentified.insert(node);
                        self.require_root(need);
                    }
                }
            }
            if !expanded {
                return Ok(());
            }
        }
    }

    pub(super) fn may_be_method(
        &self,
        callable: &CallableId,
        generics: &HashSet<BindingName>,
    ) -> Result<bool> {
        Ok(is_method_of(&callable.binding, generics)
            || self
                .packages
                .index(callable.package)?
                .s3
                .iter()
                .any(|registration| registration.method == callable.binding))
    }

    pub(super) fn possible_generics(&self) -> Result<HashSet<BindingName>> {
        let mut pending = self.retained_namespaces();
        pending.extend(self.external.lock().iter().copied());
        for name in R_PACKAGES {
            pending.extend(self.packages.resolve(name)?);
        }
        let mut packages = HashSet::new();
        let mut generics = self
            .packages
            .target_environment()
            .base_bindings
            .iter()
            .filter(|name| self.packages.is_base_function(name))
            .cloned()
            .collect::<HashSet<_>>();
        while let Some(package) = pending.pop() {
            if self.packages.name(package) == "base" || !packages.insert(package) {
                continue;
            }
            let index = self.packages.index(package)?;
            generics.extend(index.binding_names.iter().cloned());
            if self.packages.is_external(package) && !self.packages.is_platform(package) {
                for relation in
                    required_runtime_relations(&index.description).map_err(Error::Analysis)?
                {
                    pending.extend(self.packages.resolve(relation.package())?);
                }
            }
        }
        generics.extend(self.dynamic_names.lock().created_names().cloned());
        generics.extend(
            self.s3
                .lock()
                .generics
                .keys()
                .map(|key| BindingName::from(key.name.as_str())),
        );
        Ok(generics)
    }

    fn selected_method_bindings(
        &self,
        package: PackageId,
        selected: impl Fn(&str) -> bool,
    ) -> Result<BTreeSet<(PackageId, BindingName)>> {
        let image = self.image(package)?;
        let mut methods = image
            .index
            .binding_names
            .iter()
            .filter(|name| selected(name))
            .map(|name| (package, name.clone()))
            .collect::<BTreeSet<_>>();
        let imports = self.namespace_imports(package, &image)?;
        for (name, imported) in imports.names().map_err(|missing| {
            Error::Analysis(format!(
                "cannot establish S3 method names imported from `{missing}`"
            ))
        })? {
            if selected(&name) {
                let source = self.packages.resolve(&imported.package)?.ok_or_else(|| {
                    Error::Analysis(format!("missing S3 method provider `{}`", imported.package))
                })?;
                if let Some(method) = self.imported_method_binding(source, imported.binding)? {
                    methods.insert(method);
                }
            }
        }
        Ok(methods)
    }

    fn imported_method_binding(
        &self,
        mut package: PackageId,
        mut binding: BindingName,
    ) -> Result<Option<(PackageId, BindingName)>> {
        let mut seen = HashSet::new();
        while seen.insert((package, binding.clone())) {
            if self.packages.is_external(package) {
                self.external.lock().insert(package);
                return Ok(None);
            }
            let image = self.image(package)?;
            match self.resolve_name(package, &image, &binding)? {
                Resolution::Static(BindingTarget::Namespace { package, binding }) => {
                    return Ok(Some((package, binding)));
                }
                Resolution::Static(BindingTarget::Imported {
                    package: next,
                    binding: remote,
                }) => {
                    package = next;
                    binding = remote;
                }
                Resolution::Static(BindingTarget::External { package, .. }) => {
                    self.external.lock().insert(package);
                    return Ok(None);
                }
                Resolution::Static(
                    BindingTarget::Base
                    | BindingTarget::Native { .. }
                    | BindingTarget::Metadata { .. },
                ) => return Ok(None),
                Resolution::Static(BindingTarget::Private { .. }) | Resolution::OpenDynamic(_) => {
                    return Err(Error::Analysis(format!(
                        "cannot establish imported S3 method `{binding}`"
                    )));
                }
            }
        }
        Err(Error::Analysis(format!(
            "cyclic imported S3 method `{binding}`"
        )))
    }

    pub(super) fn s3_dispatch(
        &self,
        site: ParsedSite<'_>,
        parsed: &ParsedRFile,
        expression: Option<&ParsedExpression>,
        call: &CallSite,
    ) -> Result<()> {
        let (from, current, binding) = (site.node, site.package, site.binding);
        if call.callee == "NextMethod" {
            self.s3.lock().next_method_calls.push((
                from,
                current,
                binding.to_owned(),
                call.span.in_source(site.source),
            ));
            return Ok(());
        }
        let generics = match matched_static_arg(call, &["generic", "object"], "generic") {
            Some(StaticArg::String(generic)) => BTreeSet::from([generic.as_str().to_owned()]),
            Some(StaticArg::Symbol(_)) => {
                declared_strings(parsed, call, &["generic", "object"], "generic")
                    .unwrap_or_default()
            }
            _ => BTreeSet::new(),
        };
        if generics.is_empty() {
            self.diagnostic(
                from,
                current,
                Some(binding),
                RejectCode::ObjectSystem,
                "UseMethod generic is not a static string or a declared strings() value",
                Some(call.span.in_source(site.source)),
            );
            return Ok(());
        }
        for generic in generics {
            self.observe_generic(site, expression, call, &generic)?;
        }
        Ok(())
    }

    fn observe_generic(
        &self,
        site: ParsedSite<'_>,
        expression: Option<&ParsedExpression>,
        call: &CallSite,
        generic: &str,
    ) -> Result<()> {
        let (from, current, binding) = (site.node, site.package, site.binding);
        let namespace_generic = site
            .lexical_environment
            .is_namespace_of(&self.packages.name(current));
        let parameters = expression.map(|expression| expression.parameters.as_slice());
        let selector = match (
            parameters,
            matched_arg_index(call, &["generic", "object"], "object")
                .and_then(|index| call.arguments.get(index))
                .map(|argument| &argument.value),
        ) {
            (Some(parameters), None) => parameters.first().cloned(),
            (Some(parameters), Some(Some(StaticArg::Symbol(object))))
                if parameters.contains(object) =>
            {
                Some(object.clone())
            }
            _ => None,
        };
        let key = S3GenericKey {
            package: current,
            name: generic.into(),
        };
        let callable = CallableId {
            package: current,
            binding: binding.into(),
        };
        let definition = selector
            .filter(|selector| {
                namespace_generic
                    && expression.is_some_and(|expression| {
                        expression.fixed_names.contains(selector)
                            && expression
                                .frame
                                .is_some_and(|frame| frame.scope == call.scope)
                    })
            })
            .map(|selector| GenericDefinition {
                callable,
                selector: selector.as_str().to_owned(),
                formals: parameters.map_or_else(Vec::new, |parameters| {
                    parameters
                        .iter()
                        .map(|parameter| parameter.as_str().to_owned())
                        .collect()
                }),
            });
        self.connect_generic_site(
            &key,
            (from, current, Some(call.span.in_source(site.source))),
            definition,
        );
        self.refresh_s3_generic(&key)
    }

    pub(super) fn record_escape(&self, callable: CallableId) -> Result<()> {
        self.record_use(callable, None)
    }

    pub(super) fn record_use(
        &self,
        callable: CallableId,
        invocation: Option<Invocation>,
    ) -> Result<()> {
        let generics = self.s3.lock().generics_of(&callable);
        self.invocations.lock().record(callable, invocation);
        self.refresh_generics(generics)
    }

    fn refresh_generics(&self, keys: BTreeSet<S3GenericKey>) -> Result<()> {
        keys.into_iter()
            .try_for_each(|key| self.refresh_s3_generic(&key))
    }

    fn refresh_s3_generic(&self, key: &S3GenericKey) -> Result<()> {
        let callables = self.s3.lock().callables_to_check(key);
        let mut callable_is_external = false;
        for callable in callables {
            callable_is_external |= self.is_externally_callable(&callable)?;
        }
        let change = {
            let mut model = self.s3.lock();
            let invocations = self.invocations.lock();
            model.refresh(key, callable_is_external, &invocations)
        };
        let classes = match change {
            DispatchChange::Unchanged => return Ok(()),
            DispatchChange::Opened => None,
            DispatchChange::Added { classes } => Some(classes),
        };
        for namespace in self.retained_namespaces() {
            self.retain_s3_methods(namespace, &key.name, classes.as_ref())?;
        }
        Ok(())
    }

    fn is_externally_callable(&self, callable: &CallableId) -> Result<bool> {
        Ok(self.is_root(callable.package)
            && self
                .image(callable.package)?
                .index
                .exports
                .values()
                .any(|binding| binding == &callable.binding))
    }

    fn retained_namespaces(&self) -> Vec<PackageId> {
        let mut namespaces = self
            .encountered
            .lock()
            .iter()
            .copied()
            .filter(|package| !self.packages.is_external(*package))
            .collect::<Vec<_>>();
        namespaces.sort_unstable();
        namespaces
    }

    pub(super) fn retain_s3_methods_on_activation(&self, package: PackageId) -> Result<()> {
        let dispatches = self.s3.lock().dispatches();
        for (name, dispatch) in dispatches {
            match dispatch {
                S3Dispatch::Pending => {}
                S3Dispatch::Classes(classes) => {
                    self.retain_s3_methods(package, &name, Some(&classes))?;
                }
                S3Dispatch::Open => self.retain_s3_methods(package, &name, None)?,
            }
        }
        Ok(())
    }

    fn s3_method_candidates(
        &self,
        package: PackageId,
        generic: &str,
        classes: Option<&BTreeSet<ClassName>>,
    ) -> Result<BTreeMap<(PackageId, BindingName), EdgeKind>> {
        let wanted = |class: &str| classes.is_none_or(|classes| classes.contains(class));
        let registered = self
            .loaded(package)?
            .namespace
            .lock()
            .registrations
            .iter()
            .filter(|registration| {
                registration.generic.name == generic && wanted(&registration.class)
            })
            .map(|registration| registration.method.clone())
            .collect::<Vec<_>>();
        let mut methods = self.selected_method_bindings(package, |name| {
            method_class(name, generic).is_some_and(wanted)
        })?;
        methods.extend(registered.into_iter().map(|method| (package, method)));
        methods
            .into_iter()
            .map(|(owner, method)| {
                let is_registered = self.packages.index(owner)?.s3.iter().any(|registration| {
                    registration.generic.name == generic && registration.method == method
                });
                let kind = if is_registered {
                    EdgeKind::S3Registration
                } else {
                    EdgeKind::Lexical
                };
                Ok(((owner, method), kind))
            })
            .collect()
    }

    fn demand_s3_method(
        &self,
        from: NodeId,
        package: PackageId,
        generic: &str,
        method: &BindingName,
        kind: EdgeKind,
    ) {
        self.s3
            .lock()
            .closed_methods
            .insert((package, method.clone()));
        self.require(
            from,
            Need::Binding {
                package,
                binding: method.clone(),
            },
            kind,
            format!("S3 generic `{generic}` can dispatch to `{method}`"),
        );
    }

    fn retain_s3_methods(
        &self,
        package: PackageId,
        generic: &str,
        classes: Option<&BTreeSet<ClassName>>,
    ) -> Result<()> {
        let methods = self.s3_method_candidates(package, generic, classes)?;
        let sites = self.s3.lock().retain(generic, &methods);
        for ((owner, method), kind) in methods {
            for from in &sites {
                self.demand_s3_method(*from, owner, generic, &method, kind);
            }
        }
        Ok(())
    }

    fn connect_generic_site(
        &self,
        key: &S3GenericKey,
        site: (NodeId, PackageId, Option<Span>),
        definition: Option<GenericDefinition>,
    ) {
        let from = site.0;
        let retained = self.s3.lock().observe_use_method(key, site, definition);
        for ((package, method), kind) in retained {
            self.demand_s3_method(from, package, &key.name, &method, kind);
        }
    }
}

fn selector_domain(invocation: &Invocation, definition: &GenericDefinition) -> ClassDomain {
    invocation
        .argument_for(&definition.formals, &definition.selector)?
        .classes
        .clone()
}

fn implicit_classes(class: &str) -> &'static [&'static str] {
    match class {
        "integer" | "double" | "numeric" => &["integer", "double", "numeric"],
        "matrix" | "array" => &[
            "array",
            "character",
            "complex",
            "double",
            "expression",
            "integer",
            "list",
            "logical",
            "matrix",
            "numeric",
            "raw",
        ],
        _ => &[],
    }
}

fn method_class<'a>(binding: &'a str, generic: &str) -> Option<&'a str> {
    binding.strip_prefix(generic)?.strip_prefix('.')
}

pub(super) fn callable_target(resolved: &Resolution) -> Option<CallableId> {
    match resolved {
        Resolution::Static(
            BindingTarget::Namespace { package, binding }
            | BindingTarget::Imported { package, binding },
        ) => Some(CallableId {
            package: *package,
            binding: binding.clone(),
        }),
        _ => None,
    }
}

impl<P: PackageProvider> AnalyzerState<P> {
    pub(super) fn call_target(
        &self,
        source_id: crate::syntax::SourceId,
        current: PackageId,
        image: &PackageImage,
        lexical_environment: &EnvironmentLabel,
        call: &CallSite,
    ) -> Result<Option<CallableId>> {
        let fact = self.resolved_call(source_id, current, image, lexical_environment, call)?;
        Ok(fact.target().and_then(callable_target))
    }
}

impl<P: PackageProvider> AnalyzerState<P> {
    pub(super) fn retain_lexical_s3_methods(
        &self,
        site: ParsedSite<'_>,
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
        let callee_site = CalleeSite {
            call: UnidentifiedCall {
                node: site.node,
                call: Some((
                    call.callee.as_str().into(),
                    call.span.in_source(site.source),
                )),
            },
            owner: site.package,
            environment: site.lexical_environment.clone(),
        };
        if let super::call::ResolvedCallee::Established { target, name } = fact.callee() {
            return match self.dispatch_owner(target, name)? {
                CalleeDispatch::Unknown => {
                    self.s3.lock().open(callee_site.call);
                    Ok(())
                }
                CalleeDispatch::None => Ok(()),
                // These operations are handled by s3_dispatch, including declared names.
                CalleeDispatch::Owner(owner) if owner.dispatches_its_caller() => Ok(()),
                CalleeDispatch::Owner(owner) => self.retain_callee_methods(&callee_site, &owner),
            };
        }
        match self.called_value(site, expression, call)? {
            CalledValue::Functions { named, producers } => {
                self.s3.lock().returned_calls.extend(
                    producers
                        .into_iter()
                        .map(|producer| (callee_site.call.clone(), site.source, producer)),
                );
                self.retain_called_functions(&callee_site, &named)
            }
            CalledValue::Parameter(formal) => {
                self.s3.lock().parameter_calls.push((callee_site, formal));
                Ok(())
            }
            CalledValue::Unknown => {
                self.s3.lock().open(callee_site.call);
                Ok(())
            }
        }
    }

    fn retain_called_functions(
        &self,
        site: &CalleeSite,
        functions: &[(Resolution, BindingName)],
    ) -> Result<()> {
        for (target, name) in functions {
            match self.dispatch_owner(target, name)? {
                CalleeDispatch::None => {}
                CalleeDispatch::Owner(owner) if !owner.dispatches_its_caller() => {
                    self.retain_callee_methods(site, &owner)?;
                }
                CalleeDispatch::Owner(_) | CalleeDispatch::Unknown => {
                    self.s3.lock().open(site.call.clone());
                }
            }
        }
        Ok(())
    }

    fn retain_parameter_calls(&self) -> Result<()> {
        let calls = self.s3.lock().parameter_calls.clone();
        for (site, formal) in calls {
            let functions = self.invocations.lock().functions_passed(&formal);
            match functions {
                Some(functions) => self.retain_called_functions(&site, &functions)?,
                None => self.s3.lock().open(site.call),
            }
        }
        Ok(())
    }

    fn check_returned_calls(&self) {
        let producers = self.s3.lock().returned_calls.clone();
        for (call, source, producer) in producers {
            if !self.returns_own_closure(source, &producer) {
                self.s3.lock().open(call);
            }
        }
    }

    fn retain_callee_methods(&self, site: &CalleeSite, owner: &DispatchOwner) -> Result<()> {
        let observation = self.packages.dispatch_generics(owner.as_callee())?;
        match observation {
            DispatchObservation::NoDispatch => {}
            DispatchObservation::UnknownDispatch => self.s3.lock().open(site.call.clone()),
            DispatchObservation::Generics { first, rest } => {
                self.s3.lock().lexical_uses.push(LexicalDispatchUse {
                    site: site.clone(),
                    first,
                    rest,
                });
            }
        }
        Ok(())
    }

    fn settle_lexical_dispatch(&self) -> Result<()> {
        self.retain_parameter_calls()?;
        self.check_returned_calls();
        let uses = {
            let mut model = self.s3.lock();
            let uses = std::mem::take(&mut model.lexical_uses);
            if matches!(model.universe, DispatchUniverse::Unbounded { .. }) {
                return Ok(());
            }
            uses
        };
        let mut candidates = HashMap::new();
        for usage in uses {
            let Some(package) =
                self.lexical_method_namespace(usage.site.owner, &usage.site.environment)?
            else {
                continue;
            };
            for generic in std::iter::once(usage.first).chain(usage.rest) {
                let key = (package, generic.clone());
                let methods = match candidates.entry(key) {
                    std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        entry.insert(self.s3_method_candidates(package, &generic, None)?)
                    }
                };
                for (&(owner, ref method), &kind) in methods.iter() {
                    if self.is_root(owner) {
                        self.s3
                            .lock()
                            .closed_methods
                            .insert((owner, method.clone()));
                    } else {
                        self.demand_s3_method(usage.site.call.node, owner, &generic, method, kind);
                    }
                }
            }
        }
        Ok(())
    }

    fn lexical_method_namespace(
        &self,
        owner: PackageId,
        environment: &EnvironmentLabel,
    ) -> Result<Option<PackageId>> {
        let image = self.image(owner)?;
        let mut environment = environment.clone();
        let mut seen = HashSet::new();
        while let Some(private) = image.private_environment(&environment) {
            if !seen.insert(environment.clone()) {
                return Err(Error::Analysis("cyclic lexical method environment".into()));
            }
            environment = private.parent.clone();
        }
        match &environment {
            EnvironmentLabel::Namespace(name) if name != "base" => {
                let package = self.packages.resolve(name)?.ok_or_else(|| {
                    Error::Analysis(format!("missing lexical method namespace `{name}`"))
                })?;
                if self.packages.is_external(package) {
                    self.external.lock().insert(package);
                    Ok(None)
                } else {
                    Ok(Some(package))
                }
            }
            EnvironmentLabel::Namespace(_) | EnvironmentLabel::Base | EnvironmentLabel::Empty => {
                Ok(None)
            }
            EnvironmentLabel::InstalledPrivate(_) | EnvironmentLabel::Unsupported(_) => {
                Err(Error::Analysis(format!(
                    "cannot establish lexical S3 methods in `{environment}`"
                )))
            }
        }
    }

    pub(super) fn retain_primitive_dispatch(
        &self,
        node: NodeId,
        package: PackageId,
        binding: &str,
        object: &ObjectImage,
    ) -> Result<()> {
        for observation in &object.primitive_dispatch {
            let (first, rest) = match observation {
                DispatchObservation::NoDispatch => continue,
                DispatchObservation::UnknownDispatch => {
                    self.diagnostic(
                        node,
                        package,
                        Some(binding),
                        RejectCode::ObjectSystem,
                        "target R could not establish a retained primitive's S3 dispatch generics",
                        None,
                    );
                    continue;
                }
                DispatchObservation::Generics { first, rest } => (first, rest),
            };
            for generic in std::iter::once(first).chain(rest) {
                let key = S3GenericKey {
                    package,
                    name: generic.clone(),
                };
                self.connect_generic_site(&key, (node, package, None), None);
                self.refresh_s3_generic(&key)?;
            }
        }
        Ok(())
    }

    fn dispatch_owner(&self, target: &Resolution, name: &BindingName) -> Result<CalleeDispatch> {
        let owner = match target {
            Resolution::OpenDynamic(_) => return Ok(CalleeDispatch::Unknown),
            // A missing compatibility binding cannot dispatch on this target.
            Resolution::Static(BindingTarget::Base) => self
                .packages
                .is_base_binding(name)
                .then(|| DispatchOwner::Base(name.clone())),
            Resolution::Static(BindingTarget::External { package, binding })
                if self.packages.is_external(*package) =>
            {
                self.defining_namespace(*package, binding.clone())?
            }
            Resolution::Static(_) => None,
        };
        Ok(owner.map_or(CalleeDispatch::None, CalleeDispatch::Owner))
    }

    pub(super) fn defining_namespace(
        &self,
        mut package: PackageId,
        mut binding: BindingName,
    ) -> Result<Option<DispatchOwner>> {
        let mut visited = HashSet::new();
        while visited.insert((package, binding.clone())) {
            if self.packages.name(package) == "base" {
                return Ok(Some(DispatchOwner::Base(binding)));
            }
            let index = self.packages.index(package)?;
            if let Some(exported) = index.exports.get(binding.as_str()) {
                binding = exported.clone();
            }
            if index.binding_names.contains(&binding) {
                return Ok(Some(DispatchOwner::Package { package, binding }));
            }
            if let Some((source, remote)) = index.import_from(&binding) {
                let Some(next) = self.packages.resolve(source)? else {
                    return Ok(None);
                };
                (package, binding) = (next, remote.into());
                continue;
            }
            let mut provider = None;
            for import in &index.imports {
                if let ImportSpec::All {
                    package: source,
                    except,
                } = import
                    && !except.contains(&binding)
                    && let Some(next) = self.packages.resolve(source)?
                    && self.packages.name(next) != "base"
                    && self
                        .packages
                        .index(next)?
                        .exports
                        .contains_key(binding.as_str())
                {
                    provider = Some(next);
                }
            }
            match provider {
                Some(next) => package = next,
                None => return Ok(None),
            }
        }
        Ok(None)
    }
}

pub(super) enum DispatchOwner {
    Base(BindingName),
    Package {
        package: PackageId,
        binding: BindingName,
    },
}

enum CalleeDispatch {
    None,
    Owner(DispatchOwner),
    Unknown,
}

impl DispatchOwner {
    fn dispatches_its_caller(&self) -> bool {
        matches!(self, Self::Base(name) if matches!(name.as_str(), "UseMethod" | "NextMethod"))
    }

    fn as_callee(&self) -> DispatchCallee<'_> {
        match self {
            Self::Base(binding) => DispatchCallee::Base { binding },
            Self::Package { package, binding } => DispatchCallee::Package {
                package: *package,
                binding,
            },
        }
    }
}
