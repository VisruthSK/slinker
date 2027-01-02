use super::call::{Dispatched, Site};
use super::environment::{Argument, Content, EnvironmentId, Openness, Place};
use super::value::{ClassSet, HeldClasses, Owner, Part, Value};
use super::{Cover, Finding, Stop, Traced, Tracer};
use crate::analysis::arguments::affects_or_reads_the_session;
use crate::analysis::state::AnalyzerState;
use crate::base_classes::{CREATED_BY_R, IMPLICIT};
use crate::package::{
    Atom, BindingName, ClassName, ImportSpec, KnownValue, PackageId, PackageImage, PackageProvider,
    ValueData,
};
use crate::syntax::NamespaceImportResolution;
use crate::syntax::code::Code;
use std::collections::{BTreeMap, BTreeSet};

const PLATFORM: [&str; 6] = [
    "graphics",
    "grDevices",
    "methods",
    "stats",
    "tools",
    "utils",
];
const OPERATORS: [&str; 16] = [
    "+", "-", "*", "/", "^", "%%", "%/%", "==", "!=", "<", "<=", ">", ">=", "!", "&", "|",
];
const SUMMARIES: [&str; 7] = ["all", "any", "sum", "prod", "max", "min", "range"];
const MATHEMATICS: [&str; 34] = [
    "abs", "sign", "sqrt", "floor", "ceiling", "trunc", "round", "signif", "exp", "log", "expm1",
    "log1p", "cos", "sin", "tan", "cospi", "sinpi", "tanpi", "acos", "asin", "atan", "cosh",
    "sinh", "tanh", "acosh", "asinh", "atanh", "lgamma", "gamma", "digamma", "trigamma", "cumsum",
    "cumprod", "cummax",
];
const INTERNAL_GENERICS: [&str; 47] = [
    "$",
    "$<-",
    "%*%",
    "@",
    "@<-",
    "[",
    "[<-",
    "[[",
    "[[<-",
    "anyNA",
    "as.call",
    "as.character",
    "as.complex",
    "as.double",
    "as.environment",
    "as.integer",
    "as.logical",
    "as.numeric",
    "as.raw",
    "as.vector",
    "c",
    "cbind",
    "cummin",
    "dim",
    "dim<-",
    "dimnames",
    "dimnames<-",
    "is.array",
    "is.finite",
    "is.infinite",
    "is.matrix",
    "is.na",
    "is.nan",
    "is.numeric",
    "length",
    "length<-",
    "lengths",
    "levels",
    "levels<-",
    "log10",
    "log2",
    "names",
    "names<-",
    "rbind",
    "rep",
    "unlist",
    "xtfrm",
];

pub(super) fn group_of(generic: &str) -> Option<&'static str> {
    if OPERATORS.contains(&generic) {
        Some("Ops")
    } else if SUMMARIES.contains(&generic) {
        Some("Summary")
    } else if MATHEMATICS.contains(&generic) || matches!(generic, "cummin" | "log2" | "log10") {
        Some("Math")
    } else if generic == "%*%" {
        Some("matrixOps")
    } else {
        None
    }
}

pub(super) fn dispatches_internally(function: &str) -> bool {
    INTERNAL_GENERICS.contains(&function)
        || group_of(function).is_some()
        || matches!(function, "seq.int" | "seq_along")
}

fn defining_binding<P: PackageProvider>(
    state: &AnalyzerState<P>,
    package: PackageId,
    name: BindingName,
) -> crate::Result<(PackageId, BindingName)> {
    let start = (package, name);
    let mut current = start.clone();
    let mut seen = BTreeSet::new();
    while seen.insert(current.clone()) {
        let index = state.packages.index(current.0)?;
        if index.binding_names.contains(&current.1) {
            return Ok(current);
        }
        let image = PackageImage {
            index,
            bindings: Default::default(),
            private_environments: Default::default(),
        };
        let NamespaceImportResolution::Imported {
            package, binding, ..
        } = state
            .namespace_imports(current.0, &image)?
            .resolve(&current.1)
        else {
            return Ok(current);
        };
        let Some(package) = state.packages.resolve(&package)? else {
            return Ok(current);
        };
        current = (package, binding);
    }
    Ok(start)
}

struct Method {
    generic_owner: Option<Owner>,
    class: ClassName,
    function: Value,
}

#[derive(Default)]
pub(super) struct Methods {
    pub(super) packages: BTreeSet<PackageId>,
    outside: BTreeMap<Atom, Vec<Method>>,
    platform: BTreeMap<Atom, Vec<Method>>,
    platform_classes: BTreeSet<ClassName>,
    classes: BTreeSet<ClassName>,
    pub(super) reached_from_base: BTreeSet<ClassName>,
    pub(super) replace_base: bool,
}

impl Methods {
    pub(super) fn installed<P: PackageProvider>(
        state: &AnalyzerState<P>,
        also: &BTreeSet<PackageId>,
    ) -> crate::Result<Self> {
        let mut methods = Self::default();
        let mut waiting = state
            .encountered
            .lock()
            .iter()
            .chain(state.external.lock().iter())
            .chain(also)
            .copied()
            .collect::<Vec<_>>();
        while let Some(package) = waiting.pop() {
            if state.packages.is_platform(package) || !methods.packages.insert(package) {
                continue;
            }
            for import in &state.packages.index(package)?.imports {
                let (ImportSpec::All { package, .. } | ImportSpec::From { package, .. }) = import;
                waiting.extend(state.packages.resolve(package)?);
            }
        }
        for name in PLATFORM {
            if let Some(package) = state.packages.resolve(name)? {
                methods.add_package(state, package, true)?;
            }
        }
        for package in state.in_name_order(&methods.packages) {
            methods.add_package(state, package, false)?;
        }
        for name in &state.packages.target_environment().base_bindings {
            for (at, _) in name.match_indices('.') {
                methods.platform_classes.insert(name[at + 1..].into());
            }
        }
        Ok(methods)
    }

    fn add_package<P: PackageProvider>(
        &mut self,
        state: &AnalyzerState<P>,
        package: PackageId,
        is_platform: bool,
    ) -> crate::Result<()> {
        let index = state.packages.index(package)?;
        for registration in &index.s3 {
            let generic = registration.generic.name.as_str();
            let generic_owner = match &registration.generic.package {
                Some(name) if name == "base" => Some(Owner::Base),
                Some(name) => state.packages.resolve(name)?.map(Owner::Package),
                None if index.binding_names.contains(generic) => Some(Owner::Package(package)),
                None if state.packages.is_external(package) => None,
                None => {
                    let (owner, name) = defining_binding(state, package, generic.into())?;
                    let is_defined = state.packages.index(owner)?.binding_names.contains(&name);
                    if is_defined {
                        Some(Owner::Package(owner))
                    } else {
                        state
                            .packages
                            .is_base_binding(generic)
                            .then_some(Owner::Base)
                    }
                }
            };
            let method = Method {
                generic_owner,
                class: registration.class.clone(),
                function: Part::Installed(Owner::Package(package), registration.method.clone())
                    .into(),
            };
            if is_platform {
                self.platform_classes.insert(method.class.clone());
                self.platform
                    .entry(generic.into())
                    .or_default()
                    .push(method);
            } else {
                self.add(state, generic.into(), method);
            }
        }
        if !is_platform {
            for name in index.binding_names.iter() {
                for (at, _) in name.match_indices('.') {
                    let (generic, class) = (&name[..at], &name[at + 1..]);
                    let belongs_to_platform = state.packages.is_base_generic(generic)
                        || self.platform.contains_key(generic);
                    if at > 0 && (index.binding_names.contains(generic) || belongs_to_platform) {
                        self.classes.insert(class.into());
                        if belongs_to_platform {
                            self.reached_from_base.insert(class.into());
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn add<P: PackageProvider>(&mut self, state: &AnalyzerState<P>, generic: Atom, method: Method) {
        self.replace_base |= method.generic_owner != Some(Owner::Package(state.root))
            && state.packages.is_base_binding(&generic)
            && (method.class == "default" || IMPLICIT.contains(&method.class.as_str()));
        let is_own_generic = matches!(method.generic_owner, Some(Owner::Package(owner))
            if !state.packages.is_platform(owner));
        if !is_own_generic {
            self.reached_from_base.insert(method.class.clone());
        }
        self.classes.insert(method.class.clone());
        self.outside.entry(generic).or_default().push(method);
    }

    pub(super) fn classes_that_matter(&self) -> impl Iterator<Item = ClassName> + '_ {
        self.classes.iter().cloned()
    }

    pub(super) fn may_come_from_base(&self, class: &str) -> bool {
        self.platform_classes.contains(class) || CREATED_BY_R.contains(&class)
    }
}

pub(super) enum Classes {
    Exactly(Vec<ClassName>),
    Among(BTreeSet<ClassName>),
    Any,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Remaining {
    Exactly(Vec<ClassName>),
    Among(ClassSet),
    Any,
}

impl Remaining {
    pub(super) fn or(&self, other: &Self) -> Self {
        let among = |remaining: &Self| match remaining {
            Self::Exactly(classes) => Some(classes.iter().cloned().collect::<BTreeSet<_>>()),
            Self::Among(classes) => Some(BTreeSet::clone(classes)),
            Self::Any => None,
        };
        if self == other {
            return self.clone();
        }
        match (among(self), among(other)) {
            (Some(mut all), Some(more)) => {
                all.extend(more);
                Self::Among(all.into())
            }
            _ => Self::Any,
        }
    }
}

impl From<&Remaining> for Classes {
    fn from(remaining: &Remaining) -> Self {
        match remaining {
            Remaining::Exactly(classes) => Self::Exactly(classes.clone()),
            Remaining::Among(classes) => Self::Among(BTreeSet::clone(classes)),
            Remaining::Any => Self::Any,
        }
    }
}

struct Found {
    function: Value,
    class: ClassName,
    remaining: Remaining,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Fallback {
    Primitive(Atom),
    DefaultMethod,
}

pub(super) struct Generic<'a> {
    pub(super) name: &'a str,
    pub(super) owner: Owner,
    pub(super) fallback: Fallback,
    pub(super) position: usize,
    pub(super) scope: Option<EnvironmentId>,
}

impl Generic<'_> {
    fn methods_seen_from(&self, caller: EnvironmentId) -> EnvironmentId {
        self.scope.unwrap_or(caller)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Passing {
    One,
    AnyNumber,
    Nothing,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct OnUnknownObject {
    pub(super) generic: Atom,
    pub(super) owner: Owner,
    fallback: Fallback,
    position: usize,
    arguments: Vec<(Option<Atom>, Passing)>,
    pub(super) scope: EnvironmentId,
}

fn implicit_classes(value: &KnownValue) -> Vec<ClassName> {
    let shape: &[&str] = match value.attribute("dim").and_then(|dim| dim.known()) {
        None => &[],
        Some(KnownValue {
            data: ValueData::Integer(dimensions),
            ..
        }) if dimensions.len() == 2 => &["matrix", "array"],
        Some(_) => &["array"],
    };
    let kind: &[&str] = match &value.data {
        ValueData::Null => &["NULL"],
        ValueData::Logical(_) => &["logical"],
        ValueData::Integer(_) => &["integer", "numeric"],
        ValueData::Double(_) => &["double", "numeric"],
        ValueData::Character(_) => &["character"],
        ValueData::List(_) => &["list"],
        ValueData::Function(_) | ValueData::Primitive(_) => &["function"],
        ValueData::Environment(_) => &["environment"],
        ValueData::Symbol(_) => &["name"],
        ValueData::Code(_) => &["call"],
        ValueData::UnsentVector => IMPLICIT,
    };
    shape
        .iter()
        .chain(kind)
        .map(|class| ClassName::from(*class))
        .collect()
}

fn any_implicit() -> BTreeSet<ClassName> {
    IMPLICIT
        .iter()
        .map(|class| ClassName::from(*class))
        .collect()
}

impl<P: PackageProvider> Tracer<'_, P> {
    pub(super) fn dispatch_classes(&self, part: &Part, with_implicit: bool) -> Vec<Classes> {
        let implicit = |classes: Vec<ClassName>| {
            Classes::Exactly(if with_implicit { classes } else { Vec::new() })
        };
        let any_unclassed = || {
            if with_implicit {
                Classes::Among(any_implicit())
            } else {
                Classes::Exactly(Vec::new())
            }
        };
        vec![match part {
            Part::Constant(value) => match value.classes() {
                Some(classes) if !classes.is_empty() => Classes::Exactly(classes),
                Some(_) => implicit(implicit_classes(value)),
                None => Classes::Any,
            },
            Part::Code(Code::Name(_)) => implicit(vec!["name".into()]),
            Part::Code(Code::Call(call)) => implicit(vec![match &call.function {
                Code::Name(name) if IMPLICIT.contains(&name.as_str()) => name.as_str().into(),
                _ => "call".into(),
            }]),
            Part::Code(_) | Part::AnyCode | Part::Plain => any_unclassed(),
            Part::RoutineAddress(_) | Part::Unfollowed => Classes::Among(BTreeSet::new()),
            Part::Inert(classes) => {
                let mut among = BTreeSet::clone(classes);
                if with_implicit {
                    among.extend(any_implicit());
                }
                Classes::Among(among)
            }
            Part::Object(object) if !object.classes.is_empty() => {
                Classes::Exactly(object.classes.clone())
            }
            Part::Object(_) if part.is_list() == Some(true) => implicit(vec!["list".into()]),
            Part::Object(_) => any_unclassed(),
            Part::Function(closure) if !closure.classes.is_empty() => {
                Classes::Exactly(closure.classes.clone())
            }
            Part::Function(_) | Part::Installed(..) => implicit(vec!["function".into()]),
            Part::Environment(environment) => {
                let held = self.environments.get(*environment);
                if held.place.is_unknown() || held.openness == Openness::MayHoldAnything {
                    return vec![Classes::Any];
                }
                return std::iter::once(implicit(vec!["environment".into()]))
                    .chain(held.classes.iter().cloned().map(Classes::Exactly))
                    .collect();
            }
        }]
    }

    fn visible_method(&mut self, name: &str, caller: EnvironmentId) -> Traced<Option<Value>> {
        let ancestors = self.environments.ancestors(caller).collect::<Vec<_>>();
        for environment in ancestors {
            let is_top = matches!(
                *self.environments.place(environment),
                Place::Namespace(_)
                    | Place::Global
                    | Place::Base
                    | Place::Outside
                    | Place::CallersOf(_)
            );
            if !self.environments.place(environment).is_unknown()
                && let Some(value) = self.own_value(environment, name)?
            {
                let functions = value.functions();
                if !functions.is_impossible() {
                    return Ok(Some(functions));
                }
            }
            if is_top {
                break;
            }
        }
        Ok(None)
    }

    fn method_for(
        &mut self,
        generic: &str,
        owner: Owner,
        class: &str,
        caller: EnvironmentId,
    ) -> Traced<Option<Value>> {
        let name = format!("{generic}.{class}");
        if let Some(visible) = self.visible_method(&name, caller)? {
            return Ok(Some(visible));
        }
        let mut found = Vec::new();
        let mut is_certain = false;
        for table in [&self.methods.outside, &self.methods.platform] {
            for method in table.get(generic).into_iter().flatten() {
                if method.class == *class && method.generic_owner.is_none_or(|known| known == owner)
                {
                    is_certain |= method.generic_owner.is_some();
                    found.push(method.function.clone());
                }
            }
        }
        if !is_certain
            && self.state.packages.is_base_function(&name)
            && let Some(value) = self.installed_value(Owner::Base, &name)?
        {
            found.push(value);
        }
        Ok((!found.is_empty()).then(|| self.domain.join_all(found)))
    }

    fn method_names(
        &mut self,
        generic: &str,
        owner: Owner,
        caller: EnvironmentId,
    ) -> Traced<BTreeSet<ClassName>> {
        let registered = [&self.methods.outside, &self.methods.platform]
            .into_iter()
            .flat_map(|table| table.get(generic).into_iter().flatten())
            .filter(|method| method.generic_owner.is_none_or(|known| known == owner))
            .map(|method| method.class.clone());
        let mut classes = registered.collect::<BTreeSet<_>>();
        let caller = self.owner_of(caller);
        let base = (owner == Owner::Base).then_some(Owner::Base);
        let package = matches!(caller, Owner::Package(_)).then_some(caller);
        for owner in base.into_iter().chain(package) {
            classes.extend(self.methods_by_name(generic, owner)?.iter().cloned());
        }
        classes.remove("default");
        Ok(classes)
    }

    fn methods_by_name(&mut self, generic: &str, owner: Owner) -> Traced<ClassSet> {
        let key = (Atom::from(generic), owner);
        if let Some(known) = self.methods_by_name.get(&key) {
            return Ok(known.clone());
        }
        let prefix = format!("{generic}.");
        let class_of = |name: &BindingName| name.strip_prefix(&prefix).map(ClassName::from);
        let packages = &self.state.packages;
        let classes = match owner {
            Owner::Base => packages
                .target_environment()
                .base_bindings
                .iter()
                .filter(|name| packages.is_base_function(name))
                .filter_map(class_of)
                .collect::<BTreeSet<_>>(),
            Owner::Package(package) => packages
                .index(package)?
                .binding_names
                .iter()
                .filter_map(class_of)
                .collect(),
        };
        let classes = ClassSet::from(classes);
        self.methods_by_name.insert(key, classes.clone());
        Ok(classes)
    }

    fn candidates(
        &mut self,
        generic: &Generic<'_>,
        classes: &Classes,
        caller: EnvironmentId,
    ) -> Traced<(Vec<Found>, bool)> {
        let names = std::iter::once((generic.name, generic.owner))
            .chain(group_of(generic.name).map(|group| (group, Owner::Base)))
            .collect::<Vec<_>>();
        match classes {
            Classes::Exactly(classes) => {
                for (position, class) in classes.iter().enumerate() {
                    for (name, owner) in &names {
                        if let Some(function) = self.method_for(name, *owner, class, caller)? {
                            return Ok((
                                vec![Found {
                                    function,
                                    class: class.clone(),
                                    remaining: Remaining::Exactly(classes[position + 1..].to_vec()),
                                }],
                                false,
                            ));
                        }
                    }
                }
                Ok((Vec::new(), true))
            }
            Classes::Among(_) | Classes::Any => {
                let remaining = match classes {
                    Classes::Among(among) => Remaining::Among(among.clone().into()),
                    _ => Remaining::Any,
                };
                let mut found = Vec::new();
                for (name, owner) in &names {
                    for class in self.method_names(name, *owner, caller)? {
                        let is_possible = match classes {
                            Classes::Among(among) => {
                                among.contains(&class) || !self.domain.0.contains(&class)
                            }
                            _ => true,
                        };
                        if is_possible
                            && let Some(function) = self.method_for(name, *owner, &class, caller)?
                        {
                            found.push(Found {
                                function,
                                class,
                                remaining: remaining.clone(),
                            });
                        }
                    }
                }
                Ok((found, true))
            }
        }
    }

    pub(super) fn cannot_reach_packages(&self, arguments: &[Value]) -> bool {
        !self.methods.replace_base
            && arguments.iter().all(|value| {
                let mut is_disjoint = true;
                self.domain.visit_classes(value, &mut |held| {
                    is_disjoint &= self
                        .domain
                        .among_these(held)
                        .all(|class| !self.methods.reached_from_base.contains(class));
                }) && is_disjoint
            })
    }

    pub(super) fn dispatch(
        &mut self,
        generic: &Generic<'_>,
        object: &Value,
        arguments: &[Argument],
        caller: EnvironmentId,
        site: &Site,
    ) -> Traced<Value> {
        if generic.owner == Owner::Base
            && let Some(path) = std::env::var_os("SLINKER_DBG")
        {
            let why = if object.may_be_anything() {
                "ANY"
            } else if object.parts().iter().any(|p| matches!(p, Part::Inert(_)))
                && !self.cannot_reach_packages(std::slice::from_ref(object))
            {
                "PKG"
            } else {
                ""
            };
            if !why.is_empty() {
                static SEEN: std::sync::Mutex<BTreeSet<String>> =
                    std::sync::Mutex::new(BTreeSet::new());
                let labels = self
                    .stack
                    .iter()
                    .map(|f| self.frames[f.0].label.to_string())
                    .collect::<Vec<_>>();
                let at = format!(
                    "{} {}",
                    generic.name,
                    labels.last().cloned().unwrap_or_default()
                );
                let mut seen = SEEN.lock().unwrap();
                if seen.len() < 400 && seen.insert(at) {
                    use std::io::Write as _;
                    let mut out = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(path)
                        .unwrap();
                    let shown = format!("{object:?}").chars().take(160).collect::<String>();
                    let call = site
                        .span
                        .as_ref()
                        .map(|s| self.text_of_call(s).to_string())
                        .unwrap_or_default();
                    writeln!(
                        out,
                        "FIRST {why} {} `{call}` {} inputs of {:?} :: {} :: {shown}",
                        generic.name,
                        self.frames.len(),
                        self.frame
                            .map(|f| self.variants.get(&self.frames[f.0].callee).copied()),
                        labels
                            .iter()
                            .rev()
                            .take(9)
                            .cloned()
                            .collect::<Vec<_>>()
                            .join("<")
                    )
                    .unwrap();
                }
            }
        }
        if !object.may_be_anything() {
            return self.dispatch_on(generic, object, arguments, caller, site);
        }
        let known = object.known_parts();
        let mut is_inert = self.domain.is_inert(&known);
        for (position, argument) in arguments.iter().enumerate() {
            if position != generic.position && argument.content != Content::Empty {
                let value = self.argument_value(argument)?;
                is_inert &= value.may_be_anything() || self.domain.is_inert(&value);
            }
        }
        if is_inert
            && let Some(scope) =
                self.scope_of_methods(generic.name, generic.methods_seen_from(caller))
        {
            let dispatch = OnUnknownObject {
                generic: generic.name.into(),
                owner: generic.owner,
                fallback: generic.fallback.clone(),
                position: generic.position,
                arguments: arguments
                    .iter()
                    .map(|argument| {
                        let passing = match argument.content {
                            Content::AnyNumberOf(_) => Passing::AnyNumber,
                            Content::Empty => Passing::Nothing,
                            _ => Passing::One,
                        };
                        (argument.name.clone(), passing)
                    })
                    .collect(),
                scope,
            };
            let Some(value) = self.followed_on_unknown(&dispatch, site)? else {
                return self.unknown_call(arguments, site);
            };
            if known.is_impossible() {
                return Ok(value);
            }
            let of_known = self.dispatch_on(generic, &known, arguments, caller, site)?;
            return Ok(self.domain.join(&value, &of_known));
        }
        let followed = self.followed_cleanly(|tracer| {
            tracer.dispatch_on(generic, object, arguments, caller, site)
        })?;
        match followed {
            Some(value) => Ok(value),
            None => self.unknown_call(arguments, site),
        }
    }

    fn scope_of_methods(&mut self, generic: &str, caller: EnvironmentId) -> Option<EnvironmentId> {
        let prefix = format!("{generic}.");
        let defines_a_method = self
            .environments
            .ancestors(caller)
            .take_while(|environment| {
                matches!(
                    self.environments.place(*environment),
                    Place::Frame(_) | Place::Created(..)
                )
            })
            .any(|environment| {
                self.environments
                    .has_name_starting_with(environment, &prefix)
            });
        (!defines_a_method).then(|| self.namespace(self.owner_of(caller)))
    }

    fn followed_on_unknown(
        &mut self,
        dispatch: &OnUnknownObject,
        site: &Site,
    ) -> Traced<Option<Value>> {
        if self.unfollowable.contains(dispatch) {
            return Ok(None);
        }
        let cover = std::mem::replace(&mut self.cover, Cover::None);
        let followed = self.followed_cleanly(|tracer| tracer.call_on_unknown(dispatch, site));
        self.cover = cover;
        let followed = followed?;
        if followed.is_none() {
            self.unfollowable.insert(dispatch.clone());
        }
        Ok(followed)
    }

    pub(super) fn run_on_unknown(
        &mut self,
        dispatch: &OnUnknownObject,
        environment: EnvironmentId,
        site: &Site,
    ) -> Traced<Value> {
        let arguments = dispatch
            .arguments
            .iter()
            .map(|(name, passing)| Argument {
                name: name.clone(),
                content: match passing {
                    Passing::One => Content::Known(Value::unknown()),
                    Passing::AnyNumber => Content::AnyNumberOf(Value::unknown()),
                    Passing::Nothing => Content::Empty,
                },
            })
            .collect::<Vec<_>>();
        self.dispatch_on(
            &Generic {
                name: &dispatch.generic,
                owner: dispatch.owner,
                fallback: dispatch.fallback.clone(),
                position: dispatch.position,
                scope: Some(dispatch.scope),
            },
            &Value::unknown(),
            &arguments,
            environment,
            site,
        )
    }

    fn dispatch_on(
        &mut self,
        generic: &Generic<'_>,
        object: &Value,
        arguments: &[Argument],
        caller: EnvironmentId,
        site: &Site,
    ) -> Traced<Value> {
        let with_implicit = matches!(generic.fallback, Fallback::DefaultMethod);
        let mut result = Value::impossible();
        let mut parts = object
            .parts()
            .iter()
            .map(|part| (Value::from(part.clone()), Some(part)))
            .collect::<Vec<_>>();
        if object.may_be_anything() {
            parts.push((Value::unknown(), None));
        }
        for (value, part) in parts {
            if part == Some(&Part::Unfollowed) {
                self.leave_unreported(Finding::UnknownFunction(generic.name.into()));
                result = self.domain.join(&result, &value);
                continue;
            }
            let classes = match part {
                Some(part) => self.dispatch_classes(part, with_implicit),
                None => vec![Classes::Any],
            };
            if generic.owner == Owner::Base && matches!(classes.as_slice(), [Classes::Among(_)]) {
                let mut values = vec![value.clone()];
                for (position, argument) in arguments.iter().enumerate() {
                    if position != generic.position {
                        values.push(self.argument_value(argument)?);
                    }
                }
                if self.cannot_reach_packages(&values) {
                    let made = self.made_by_base(&values);
                    result = self.domain.join(&result, &made);
                    continue;
                }
            }
            for classes in classes {
                let (found, falls_through) =
                    self.candidates(generic, &classes, generic.methods_seen_from(caller))?;
                for found in found {
                    let called = self.call_method(
                        &found.function,
                        &with_argument(arguments, generic.position, value.clone()),
                        caller,
                        &site.within(&format!("{}.{}", generic.name, found.class)),
                        Dispatched {
                            generic: generic.name.into(),
                            owner: generic.owner,
                            object: value.clone(),
                            remaining: found.remaining,
                        },
                    )?;
                    result = self.domain.join(&result, &called);
                }
                if falls_through {
                    let arguments = with_argument(arguments, generic.position, value.clone());
                    let called = self.fall_back(generic, &value, &arguments, caller, site)?;
                    result = self.domain.join(&result, &called);
                }
            }
        }
        Ok(result)
    }

    fn fall_back(
        &mut self,
        generic: &Generic<'_>,
        object: &Value,
        arguments: &[Argument],
        caller: EnvironmentId,
        site: &Site,
    ) -> Traced<Value> {
        match &generic.fallback {
            Fallback::Primitive(name) => self.primitive_default(name, arguments, caller, site),
            Fallback::DefaultMethod => {
                let default = self.method_for(
                    generic.name,
                    generic.owner,
                    "default",
                    generic.methods_seen_from(caller),
                )?;
                match default {
                    Some(default) => self.call_method(
                        &default,
                        arguments,
                        caller,
                        &site.within(&format!("{}.default", generic.name)),
                        Dispatched {
                            generic: generic.name.into(),
                            owner: generic.owner,
                            object: object.clone(),
                            remaining: Remaining::Exactly(Vec::new()),
                        },
                    ),
                    None if generic.owner == Owner::Base
                        && self.primitive_name(generic.name)?.is_some() =>
                    {
                        self.primitive_default(generic.name, arguments, caller, site)
                    }
                    None => Ok(Value::impossible()),
                }
            }
        }
    }

    pub(super) fn call_method(
        &mut self,
        method: &Value,
        arguments: &[Argument],
        caller: EnvironmentId,
        site: &Site,
        dispatched: Dispatched,
    ) -> Traced<Value> {
        self.dispatching = Some(dispatched);
        let result = self.call_value(method, arguments, caller, site);
        self.dispatching = None;
        result
    }

    pub(super) fn call_next_method(
        &mut self,
        environment: EnvironmentId,
        extra: Vec<Argument>,
        site: &Site,
    ) -> Traced<Value> {
        let Some(id) = self.frame_of(environment) else {
            return self.unknown_call(&extra, site);
        };
        let frame = &self.frames[id.0];
        let held = self.environments.get(frame.environment);
        let may_change_dispatch =
            held.may_change_dispatch || held.openness == Openness::MayHoldAnything;
        let Some(dispatched) = frame.dispatched.clone().filter(|_| !may_change_dispatch) else {
            self.report(Finding::UnknownFunction("NextMethod()".into()));
            return Ok(self.unfollowed());
        };
        let mut arguments = self.passed_to(id).to_vec();
        for argument in extra {
            let known = argument.name.as_ref().and_then(|name| {
                arguments
                    .iter()
                    .position(|known| known.name.as_ref() == Some(name))
            });
            match known {
                Some(position) => arguments[position] = argument,
                None => arguments.push(argument),
            }
        }
        let fallback =
            if dispatched.owner == Owner::Base && dispatches_internally(&dispatched.generic) {
                Fallback::Primitive(dispatched.generic.clone())
            } else {
                Fallback::DefaultMethod
            };
        let classes = Classes::from(&dispatched.remaining);
        if dispatched.owner == Owner::Base
            && matches!(classes, Classes::Among(_))
            && !affects_or_reads_the_session("base", &dispatched.generic)
        {
            let values = self.argument_values(&arguments)?;
            if self.cannot_reach_packages(&values) {
                return Ok(self.made_by_base(&values));
            }
        }
        let mut result = Value::impossible();
        let caller = self.whoever_called(id);
        for scope in self.scopes_of_methods(id) {
            let generic = Generic {
                name: &dispatched.generic,
                owner: dispatched.owner,
                fallback: fallback.clone(),
                position: 0,
                scope: Some(scope),
            };
            let next = if matches!(classes, Classes::Any) {
                self.dispatch(&generic, &Value::unknown(), &arguments, caller, site)?
            } else {
                self.next_methods(&generic, &classes, &dispatched, &arguments, caller, site)?
            };
            result = self.domain.join(&result, &next);
        }
        Ok(result)
    }

    fn next_methods(
        &mut self,
        generic: &Generic<'_>,
        classes: &Classes,
        dispatched: &Dispatched,
        arguments: &[Argument],
        caller: EnvironmentId,
        site: &Site,
    ) -> Traced<Value> {
        let (found, falls_through) =
            self.candidates(generic, classes, generic.methods_seen_from(caller))?;
        let mut result = Value::impossible();
        for found in found {
            let called = self.call_method(
                &found.function,
                arguments,
                caller,
                &site.within(&format!("{}.{}", generic.name, found.class)),
                Dispatched {
                    remaining: found.remaining,
                    ..dispatched.clone()
                },
            )?;
            result = self.domain.join(&result, &called);
        }
        if falls_through {
            let called = self.fall_back(generic, &dispatched.object, arguments, caller, site)?;
            result = self.domain.join(&result, &called);
        }
        Ok(result)
    }

    pub(super) fn register_method(
        &mut self,
        generic: &Value,
        class: &Value,
        method: &Value,
        environment: EnvironmentId,
    ) -> Traced<()> {
        let (Some(generics), Some(classes)) = (generic.only_strings(), class.only_strings()) else {
            self.report(Finding::UnknownCode("registerS3method()".into()));
            return Ok(());
        };
        let mut functions = method.functions();
        for name in method.only_strings().into_iter().flatten() {
            if let Some(found) = self.lookup(environment, &name, true)? {
                functions = self.domain.join(&functions, &found);
            }
        }
        for generic in &generics {
            for class in &classes {
                let class = ClassName::from(class.as_str());
                let is_new = !self.domain.0.contains(&class);
                let known = self.methods.outside.entry(generic.clone()).or_default();
                let registered = known
                    .iter_mut()
                    .find(|known| known.class == class && known.function.is_same_as(&functions));
                if registered.is_none() {
                    self.methods.add(
                        self.state,
                        generic.clone(),
                        Method {
                            generic_owner: None,
                            class: class.clone(),
                            function: functions.clone(),
                        },
                    );
                    self.everything_changed();
                }
                if is_new {
                    self.domain.0.insert(class);
                    return Err(Stop::Restart);
                }
            }
        }
        Ok(())
    }

    pub(super) fn made_by_base(&self, arguments: &[Value]) -> Value {
        let mut others = BTreeSet::new();
        let are_inert = arguments.iter().all(|argument| {
            self.domain.visit_classes(argument, &mut |held| {
                if !matches!(held, HeldClasses::All(held) if *held == self.classes_from_base) {
                    others.extend(
                        self.domain
                            .among_these(held)
                            .filter(|class| !self.classes_from_base.contains(*class))
                            .cloned(),
                    );
                }
            })
        });
        if !are_inert {
            return Value::unknown();
        }
        Part::Inert(if others.is_empty() {
            self.classes_from_base.clone()
        } else {
            others.extend(self.classes_from_base.iter().cloned());
            self.domain.set_of(others)
        })
        .into()
    }
}

fn with_argument(arguments: &[Argument], position: usize, value: Value) -> Vec<Argument> {
    let mut arguments = arguments.to_vec();
    match arguments.get_mut(position) {
        Some(argument) if !matches!(argument.content, Content::AnyNumberOf(_)) => {
            argument.content = Content::Known(value);
        }
        _ => arguments.insert(position.min(arguments.len()), Argument::known(value)),
    }
    arguments
}
