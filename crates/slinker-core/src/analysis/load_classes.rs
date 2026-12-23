use super::arguments::{matched_arg_index, matched_static_arg};
use super::call::ResolvedCallee;
use super::native::NativeCallClasses;
use super::resolution::{BindingTarget, MetadataBinding, Resolution};
use super::state::{AnalyzerState, ParsedSite};
use crate::Result;
use crate::analysis::NodeId;
use crate::base_classes::{APPLIERS, BINDERS, CLASSLESS, CONDITIONS, FAMILIES, HOLDERS, IMPLICIT};
use crate::package::{
    Atom, BindingName, ClassName, GenericName, HeldClasses, ObjectImage, PackageImage,
    PackageProvider, reachable_environment_labels,
};
use crate::syntax::{CallSite, CalleeKind, OptionUses, ParsedExpression, StaticArg};
use std::collections::BTreeSet;

const GROUP_GENERICS: [(&str, &[&str]); 1] = [("Ops", &["==", "!=", "<", "<=", ">", ">=", "!"])];
const SOURCE_ATTRIBUTES: [&str; 3] = ["srcref", "srcfile", "wholeSrcref"];

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum ClassSource {
    Unknown(Atom),
    Class(ClassName),
    OptionPassedTo(GenericName),
    OptionInVariable,
    CallerFrame,
    MayBindDispatchClass,
    NextMethod,
    Dispatch(GenericName),
}

#[derive(Clone, Debug)]
pub(super) struct S3Method {
    generic: GenericName,
    class: ClassName,
}

impl S3Method {
    pub(super) fn new(generic: &str, class: &str) -> Self {
        Self {
            generic: generic.into(),
            class: class.into(),
        }
    }
}

pub(super) enum LoadClasses {
    Any,
    Known {
        classes: BTreeSet<ClassName>,
        generics: BTreeSet<GenericName>,
    },
}

impl ClassSource {
    #[cfg(feature = "profile")]
    pub(super) fn label(&self) -> String {
        match self {
            Self::Unknown(name) => name.to_string(),
            Self::Class(class) => format!("class {class}"),
            Self::OptionPassedTo(generic) => format!("option passed to {generic}"),
            Self::OptionInVariable => "option in a variable".into(),
            Self::CallerFrame => "caller frame".into(),
            Self::MayBindDispatchClass => ".Class".into(),
            Self::NextMethod => "NextMethod".into(),
            Self::Dispatch(generic) => format!("UseMethod({generic})"),
        }
    }
}

impl LoadClasses {
    pub(super) fn can_run(&self, method: &S3Method) -> bool {
        match self {
            Self::Any => true,
            Self::Known { classes, generics } => {
                always_exists(&method.class)
                    || classes.contains(&method.class)
                    || generics.contains(&method.generic)
            }
        }
    }
}

fn always_exists(class: &str) -> bool {
    IMPLICIT.contains(&class) || CONDITIONS.contains(&class)
}

#[derive(Default)]
pub(super) struct OutsideMethods {
    names: BTreeSet<BindingName>,
    classes: BTreeSet<ClassName>,
    generics: BTreeSet<GenericName>,
}

impl OutsideMethods {
    fn runs_for(&self, class: &str) -> bool {
        let suffix = format!(".{class}");
        self.classes.contains(class) || self.names.iter().any(|name| name.ends_with(&suffix))
    }

    fn implements(&self, generic: &str) -> bool {
        let prefix = format!("{generic}.");
        self.generics.contains(generic) || self.names.iter().any(|name| name.starts_with(&prefix))
    }

    pub(super) fn classes_from(&self, sources: &BTreeSet<ClassSource>) -> LoadClasses {
        let mut classes = BTreeSet::new();
        let mut generics = BTreeSet::new();
        let together = [
            (ClassSource::OptionInVariable, ClassSource::CallerFrame),
            (ClassSource::MayBindDispatchClass, ClassSource::NextMethod),
        ];
        if together
            .iter()
            .any(|(one, other)| sources.contains(one) && sources.contains(other))
        {
            return LoadClasses::Any;
        }
        for source in sources {
            match source {
                ClassSource::Unknown(_) => return LoadClasses::Any,
                ClassSource::OptionInVariable
                | ClassSource::CallerFrame
                | ClassSource::MayBindDispatchClass
                | ClassSource::NextMethod => {}
                ClassSource::OptionPassedTo(generic) => {
                    generics.insert(generic.clone());
                }
                ClassSource::Dispatch(generic) => {
                    if self.implements(generic) {
                        return LoadClasses::Any;
                    }
                }
                ClassSource::Class(class) if always_exists(class) => {}
                ClassSource::Class(class) => {
                    let mut families = FAMILIES
                        .iter()
                        .filter(|family| family.contains(&class.as_str()))
                        .peekable();
                    if families.peek().is_none() {
                        if self.runs_for(class) {
                            return LoadClasses::Any;
                        }
                        classes.insert(class.clone());
                    }
                    classes.extend(
                        families
                            .copied()
                            .flatten()
                            .map(|class| ClassName::from(*class)),
                    );
                }
            }
        }
        LoadClasses::Known { classes, generics }
    }
}

impl<P: PackageProvider> AnalyzerState<P> {
    pub(super) fn outside_methods(&self) -> Result<OutsideMethods> {
        let mut outside = OutsideMethods {
            names: self.packages.target_environment().base_bindings.clone(),
            ..OutsideMethods::default()
        };
        let mut packages = self
            .external
            .lock()
            .iter()
            .copied()
            .collect::<BTreeSet<_>>();
        for name in ["graphics", "grDevices", "methods", "stats", "utils"] {
            packages.extend(self.packages.resolve(name)?);
        }
        packages.retain(|package| self.packages.name(*package) != "base");
        for package in packages {
            for registration in &self.packages.index(package)?.s3 {
                outside.classes.insert(registration.class.clone());
                outside.generics.insert(registration.generic.name.clone());
            }
        }
        Ok(outside)
    }

    fn create_class(
        &self,
        site: ParsedSite<'_>,
        source: ClassSource,
        span: crate::syntax::TextRange,
    ) {
        self.dependencies.lock().create_class(
            site.node,
            source,
            Some(&span.in_source(site.source)),
        );
    }

    pub(super) fn observe_object_classes(
        &self,
        node: NodeId,
        image: &PackageImage,
        object: &ObjectImage,
    ) {
        let mut held = object.held_classes.clone();
        for label in reachable_environment_labels(image, [object]) {
            if let Some(environment) = image.private_environment(&label) {
                for binding in environment.bindings.values() {
                    held.absorb(binding.object.held_classes.clone());
                }
            }
        }
        let mut dependencies = self.dependencies.lock();
        match held {
            HeldClasses::Unknown => {
                dependencies.create_class(node, ClassSource::Unknown("stored object".into()), None);
            }
            HeldClasses::Known(classes) => {
                for class in classes {
                    dependencies.create_class(node, ClassSource::Class(class), None);
                }
            }
        }
    }

    pub(super) fn observe_value_classes(
        &self,
        site: ParsedSite<'_>,
        expression: &ParsedExpression,
        name: &str,
        resolved: &Resolution,
        span: crate::syntax::TextRange,
    ) {
        match resolved {
            Resolution::Static(
                BindingTarget::Namespace { .. }
                | BindingTarget::Imported { .. }
                | BindingTarget::Private { .. }
                | BindingTarget::Metadata {
                    binding: MetadataBinding::PackageName,
                    ..
                },
            ) => {}
            Resolution::Static(BindingTarget::Native { .. }) => {
                self.create_class(site, ClassSource::Class("NativeSymbolInfo".into()), span);
            }
            Resolution::Static(BindingTarget::Base) => {
                let is_called = expression
                    .calls
                    .starting_at(span.start)
                    .any(|call| call.callee.as_str() == name);
                if !(is_called && depends_on_arguments(name)) {
                    self.observe_base_value(site, name, span);
                }
            }
            Resolution::Static(BindingTarget::External { .. } | BindingTarget::Metadata { .. })
            | Resolution::OpenDynamic(_) => {
                self.create_class(site, ClassSource::Unknown(name.into()), span);
            }
        }
    }

    fn observe_base_value(&self, site: ParsedSite<'_>, name: &str, span: crate::syntax::TextRange) {
        if CLASSLESS.contains(&name) {
            return;
        }
        match HOLDERS.iter().find(|holder| holder.name == name) {
            Some(holder) => {
                for class in holder.classes {
                    self.create_class(site, ClassSource::Class((*class).into()), span);
                }
            }
            None => self.create_class(site, ClassSource::Unknown(name.into()), span),
        }
    }

    pub(super) fn observe_call_classes(
        &self,
        site: ParsedSite<'_>,
        expression: &ParsedExpression,
        call: &CallSite,
    ) -> Result<()> {
        let resolved = self.resolved_call(
            site.source,
            site.package,
            site.image,
            site.lexical_environment,
            call,
        )?;
        let target = match resolved.callee() {
            ResolvedCallee::Local => {
                if site.lexical_environment.is_unsupported() {
                    self.create_class(site, ClassSource::Unknown(call.callee.clone()), call.span);
                }
                return Ok(());
            }
            ResolvedCallee::Conditional(target) | ResolvedCallee::Established { target, .. } => {
                target
            }
        };
        if !matches!(target, Resolution::Static(BindingTarget::Base)) {
            return Ok(());
        }
        if !depends_on_arguments(&call.callee) {
            self.observe_base_value(site, &call.callee, call.span);
            return Ok(());
        }
        for source in self.sources_from_arguments(site, expression, call)? {
            self.create_class(site, source, call.span);
        }
        Ok(())
    }

    fn sources_from_arguments(
        &self,
        site: ParsedSite<'_>,
        expression: &ParsedExpression,
        call: &CallSite,
    ) -> Result<Vec<ClassSource>> {
        let unknown = vec![ClassSource::Unknown(call.callee.clone())];
        let named = |classes: Option<BTreeSet<ClassName>>| match classes {
            Some(classes) => classes.into_iter().map(ClassSource::Class).collect(),
            None => vec![ClassSource::Unknown(call.callee.clone())],
        };
        let own_namespace = |name: &str| {
            self.known_package(name)
                .is_some_and(|package| !self.packages.is_external(package))
        };
        if let Some(applier) = APPLIERS.iter().find(|applier| call.callee == applier.name) {
            let applies_a_function = matched_arg_index(call, applier.formals, applier.function)
                .and_then(|index| call.arguments.get(index))
                .is_some_and(|argument| {
                    argument.is_function_literal || argument.functions.is_some()
                });
            return Ok(if applies_a_function {
                Vec::new()
            } else {
                unknown
            });
        }
        if let Some((_, formals, bound)) = BINDERS.iter().find(|(name, ..)| call.callee == *name) {
            return Ok(match matched_static_arg(call, formals, bound) {
                Some(StaticArg::String(name)) if name != ".Class" => Vec::new(),
                _ => vec![ClassSource::MayBindDispatchClass],
            });
        }
        Ok(match call.callee.as_str() {
            "NextMethod" if expression.fixed_names.contains(".Class") => {
                vec![ClassSource::NextMethod]
            }
            "structure" => named(structure_classes(expression, call)),
            "class<-" | "oldClass<-" => {
                named(replacement_classes(expression, call, &["x", "value"]))
            }
            "attr<-" => {
                const FORMALS: &[&str] = &["x", "which", "value"];
                match matched_static_arg(call, FORMALS, "which") {
                    Some(StaticArg::String(name)) if name == "class" => {
                        named(replacement_classes(expression, call, FORMALS))
                    }
                    Some(StaticArg::String(_)) => Vec::new(),
                    _ => unknown,
                }
            }
            "attr" => match matched_static_arg(call, &["x", "which", "exact"], "which") {
                Some(StaticArg::String(name))
                    if !SOURCE_ATTRIBUTES
                        .iter()
                        .any(|attribute| attribute.starts_with(name.as_str())) =>
                {
                    Vec::new()
                }
                _ => unknown,
            },
            ".Call" | ".External" | ".External2" | ".External.graphics" | ".Call.graphics"
            | ".C" | ".Fortran" => match self.native_call_classes(site, call)? {
                NativeCallClasses::Unknown => unknown,
                NativeCallClasses::Known(classes) => {
                    classes.into_iter().map(ClassSource::Class).collect()
                }
            },
            "getOption" => match expression
                .option_reads
                .iter()
                .find(|read| read.span == call.span)
                .map(|read| &read.uses)
            {
                Some(OptionUses::Known {
                    generics,
                    held_in_variable,
                }) => with_operator_groups(generics)
                    .chain(held_in_variable.then_some(ClassSource::OptionInVariable))
                    .collect(),
                Some(OptionUses::Unknown) | None => unknown,
            },
            "UseMethod" => match matched_static_arg(call, &["generic", "object"], "generic") {
                Some(StaticArg::String(generic)) => {
                    vec![ClassSource::Dispatch(generic.as_str().into())]
                }
                _ => unknown,
            },
            "registerS3method" => Vec::new(),
            "asNamespace" | "getNamespace" => match call.static_arg(0) {
                Some(StaticArg::String(name))
                    if call.arguments.len() == 1 && own_namespace(name) =>
                {
                    Vec::new()
                }
                _ => unknown,
            },
            "baseenv" if is_registration_target(expression, call) => Vec::new(),
            "environment" if call.arguments.is_empty() => vec![ClassSource::CallerFrame],
            "parent.frame"
                if call.arguments.is_empty()
                    && !matches!(site.binding, ".onLoad" | ".onAttach") =>
            {
                vec![ClassSource::CallerFrame]
            }
            _ => unknown,
        })
    }
}

fn depends_on_arguments(name: &str) -> bool {
    matches!(
        name,
        "structure"
            | "class<-"
            | "oldClass<-"
            | "attr<-"
            | "attr"
            | ".Call"
            | ".Call.graphics"
            | ".External"
            | ".External2"
            | ".External.graphics"
            | ".C"
            | ".Fortran"
            | "getOption"
            | "UseMethod"
            | "NextMethod"
            | "registerS3method"
            | "baseenv"
            | "asNamespace"
            | "getNamespace"
            | "environment"
            | "parent.frame"
    ) || APPLIERS.iter().any(|applier| applier.name == name)
        || BINDERS.iter().any(|(binder, ..)| *binder == name)
}

fn is_registration_target(expression: &ParsedExpression, call: &CallSite) -> bool {
    expression.calls.iter().any(|registration| {
        registration.callee == "registerS3method"
            && registration.callee_kind == CalleeKind::DefinitelyExternal
            && matched_arg_index(
                registration,
                &["genname", "class", "method", "envir"],
                "envir",
            )
            .and_then(|index| registration.arguments.get(index))
            .is_some_and(|argument| argument.span == Some(call.span))
    })
}

fn with_operator_groups(generics: &BTreeSet<Atom>) -> impl Iterator<Item = ClassSource> + '_ {
    let groups = GROUP_GENERICS
        .into_iter()
        .filter(|(_, members)| members.iter().any(|member| generics.contains(*member)))
        .map(|(group, _)| group);
    generics
        .iter()
        .map(Atom::as_str)
        .chain(groups)
        .map(|generic| ClassSource::OptionPassedTo(generic.into()))
}

fn structure_classes(
    expression: &ParsedExpression,
    call: &CallSite,
) -> Option<BTreeSet<ClassName>> {
    let mut classes = BTreeSet::new();
    for argument in &call.arguments {
        match argument.name.as_deref() {
            Some("class" | ".class") => {
                classes.extend(literal_classes(
                    expression,
                    argument.span?,
                    &argument.value,
                )?);
            }
            None if matches!(&argument.value, Some(StaticArg::Symbol(name)) if name == "...") => {
                return None;
            }
            _ => {}
        }
    }
    Some(classes)
}

fn literal_classes(
    expression: &ParsedExpression,
    span: crate::syntax::TextRange,
    value: &Option<StaticArg>,
) -> Option<BTreeSet<ClassName>> {
    if let Some(StaticArg::String(class)) = value {
        return Some(BTreeSet::from([class.as_str().into()]));
    }
    let call = expression.calls.spanning(span)?;
    if call.callee_kind != CalleeKind::DefinitelyExternal {
        return None;
    }
    match call.callee.as_str() {
        "c" => call
            .arguments
            .iter()
            .map(|argument| literal_classes(expression, argument.span?, &argument.value))
            .try_fold(BTreeSet::new(), |mut classes, found| {
                classes.extend(found?);
                Some(classes)
            }),
        "class" | "oldClass" => Some(BTreeSet::new()),
        _ => None,
    }
}

fn replacement_classes(
    expression: &ParsedExpression,
    call: &CallSite,
    formals: &[&str],
) -> Option<BTreeSet<ClassName>> {
    if let Some(replacement) = expression
        .replacement_values
        .iter()
        .find(|replacement| replacement.target == call.span)
    {
        return literal_classes(expression, replacement.span, &replacement.value);
    }
    let value = &call.arguments[matched_arg_index(call, formals, "value")?];
    literal_classes(expression, value.span?, &value.value)
}
