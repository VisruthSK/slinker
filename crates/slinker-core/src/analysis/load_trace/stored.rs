use super::call::Site;
use super::environment::{Argument, Binding, Content, EnvironmentId, Openness, Place, Promise};
use super::value::{Closure, Contents, DispatchClasses, Object, Owner, Part, Value};
use super::{Finding, Stop, Traced, Tracer};
use crate::package::{
    Atom, BindingName, BindingRepresentation, ClassName, ClosureSource, EnvironmentLabel,
    KnownValue, MemberPath, MemberStep, NativeInterface, ObjectImage, PackageId, PackageImage,
    PackageProvider, StoredValue, ValueData,
};
use crate::syntax::SourceKey;
use crate::syntax::code::Code;
use crate::syntax::oak::read_code;
use std::collections::BTreeMap;
use std::sync::Arc;

const SESSION_FACTS: [&str; 9] = [
    ".Library",
    ".Library.site",
    ".Machine",
    ".Options",
    ".Platform",
    ".leap.seconds",
    "R.version",
    "R.version.string",
    "version",
];

struct Holder<'a> {
    owner: Owner,
    key: SourceKey,
    label: Atom,
    object: &'a ObjectImage,
}

impl<P: PackageProvider> Tracer<'_, P> {
    pub(super) fn package_name(&self, owner: Owner) -> Atom {
        match owner {
            Owner::Base => "base".into(),
            Owner::Package(package) => self.state.packages.name(package).as_str().into(),
        }
    }

    pub(super) fn owner_named(&self, package: &str) -> Traced<Option<Owner>> {
        if package == "base" {
            return Ok(Some(Owner::Base));
        }
        Ok(self.state.packages.resolve(package)?.map(Owner::Package))
    }

    pub(super) fn namespace(&mut self, owner: Owner) -> EnvironmentId {
        match owner {
            Owner::Base => self.base(),
            Owner::Package(package) => {
                let base = self.base();
                self.environments.at(Place::Namespace(package), Some(base))
            }
        }
    }

    pub(super) fn base(&mut self) -> EnvironmentId {
        let global = self.global();
        self.environments.at(Place::Base, Some(global))
    }

    pub(super) fn global(&mut self) -> EnvironmentId {
        self.environments.at(Place::Global, None)
    }

    pub(super) fn outside(&mut self) -> EnvironmentId {
        self.environments.at(Place::Outside, None)
    }

    fn environment_labelled(
        &mut self,
        holder: Owner,
        label: &EnvironmentLabel,
    ) -> Traced<EnvironmentId> {
        Ok(match label {
            EnvironmentLabel::Namespace(name) => match self.owner_named(name)? {
                Some(owner) => self.namespace(owner),
                None => self.outside(),
            },
            EnvironmentLabel::Base => self.base(),
            EnvironmentLabel::Empty => self.environments.at(Place::Empty, None),
            EnvironmentLabel::Unsupported(_) => self.outside(),
            EnvironmentLabel::InstalledPrivate(_) => {
                let Owner::Package(package) = holder else {
                    return Ok(self.outside());
                };
                let place = Place::Private(package, label.clone());
                if let Some(known) = self.environments.known_at(&place) {
                    return Ok(known);
                }
                let parent = self
                    .private_environments
                    .get(&(package, label.clone()))
                    .map(|environment| environment.parent.clone());
                match parent {
                    Some(parent) => {
                        let id = self.environments.at(place, None);
                        let parent = self.environment_labelled(holder, &parent)?;
                        self.environments.get_mut(id).parent = Some(parent);
                        id
                    }
                    None => self.outside(),
                }
            }
        })
    }

    pub(super) fn package_image(
        &mut self,
        package: PackageId,
        name: &str,
    ) -> Traced<Option<Arc<PackageImage>>> {
        if !self
            .state
            .packages
            .index(package)?
            .binding_names
            .contains(name)
        {
            return Ok(None);
        }
        let image = self.state.packages.binding_image(package, name)?;
        for (label, environment) in &image.private_environments {
            self.private_environments
                .entry((package, label.clone()))
                .or_insert_with(|| Arc::clone(environment));
        }
        Ok(Some(image))
    }

    pub(super) fn installed_object(
        &mut self,
        owner: Owner,
        name: &str,
    ) -> Traced<Option<Arc<ObjectImage>>> {
        let key = (owner, BindingName::from(name));
        if let Some(known) = self.objects.get(&key) {
            return Ok(known.clone());
        }
        let object = match owner {
            Owner::Base if self.state.packages.is_base_binding(name) => {
                Some(self.state.packages.base_binding(name)?)
            }
            Owner::Base => None,
            Owner::Package(package) => self.package_image(package, name)?.and_then(|image| {
                image
                    .binding(name)
                    .map(|binding| Arc::new(binding.object.clone()))
            }),
        };
        self.objects.insert(key, object.clone());
        Ok(object)
    }

    fn routine(&mut self, owner: Owner, name: &str) -> Traced<Option<Value>> {
        const KINDS: [(NativeInterface, &str); 4] = [
            (NativeInterface::C, "CRoutine"),
            (NativeInterface::Call, "CallRoutine"),
            (NativeInterface::Fortran, "FortranRoutine"),
            (NativeInterface::External, "ExternalRoutine"),
        ];
        let Owner::Package(package) = owner else {
            return Ok(None);
        };
        let index = self.state.packages.index(package)?;
        let mut found = Vec::new();
        for component in &index.dynlibs {
            for bound in component.bindings().filter(|bound| bound.binding == *name) {
                let registered_as = |interface| {
                    component.library.routines().is_some_and(|routines| {
                        routines
                            .of(interface)
                            .iter()
                            .any(|routine| routine.name == bound.symbol)
                    })
                };
                let kinds = KINDS
                    .iter()
                    .filter(|(interface, _)| registered_as(*interface))
                    .map(|(_, kind)| Some(*kind))
                    .collect::<Vec<_>>();
                let kinds = if kinds.is_empty() { vec![None] } else { kinds };
                for kind in kinds {
                    let mut fields = vec![
                        (Some("name".into()), Value::string(bound.symbol.as_str())),
                        (Some("address".into()), Part::RoutineAddress(package).into()),
                        (
                            Some("dll".into()),
                            Part::Object(Arc::new(Object {
                                classes: vec!["DLLInfo".into()],
                                contents: Contents::Unlisted(Value::base_data()),
                                attributes: Value::impossible(),
                            }))
                            .into(),
                        ),
                    ];
                    if kind.is_some() {
                        fields.push((Some("numParameters".into()), Value::plain()));
                    }
                    found.push(
                        Part::Object(Arc::new(Object {
                            classes: kind
                                .into_iter()
                                .chain(["NativeSymbolInfo"])
                                .map(ClassName::from)
                                .collect(),
                            contents: Contents::Ordered(fields),
                            attributes: Value::impossible(),
                        }))
                        .into(),
                    );
                }
            }
        }
        Ok((!found.is_empty()).then(|| self.domain.join_all(found)))
    }

    pub(super) fn installed_value(&mut self, owner: Owner, name: &str) -> Traced<Option<Value>> {
        if owner == Owner::Base && SESSION_FACTS.contains(&name) {
            return Ok(Some(Value::base_data()));
        }
        match (owner, name) {
            (Owner::Base, ".GlobalEnv") => return Ok(Some(self.global().into())),
            (Owner::Base, ".BaseNamespaceEnv") => return Ok(Some(self.base().into())),
            _ => {}
        }
        let key = (owner, BindingName::from(name));
        if let Some(known) = self.stored.get(&key) {
            return Ok(known.clone());
        }
        let Some(object) = self.installed_object(owner, name)? else {
            let routine = self.routine(owner, name)?;
            self.stored.insert(key, routine.clone());
            return Ok(routine);
        };
        let is_plain_function = object.is_function()
            && object.value.known().is_some_and(|value| {
                value.attributes.is_empty()
                    && (owner == Owner::Base || !matches!(value.data, ValueData::Primitive(_)))
            });
        let value = if is_plain_function {
            Part::Installed(owner, key.1.clone()).into()
        } else {
            self.value_of(&Holder {
                owner,
                key: SourceKey::Binding(key.1.clone()),
                label: name.into(),
                object: &object,
            })?
        };
        self.stored.insert(key, Some(value.clone()));
        Ok(Some(value))
    }

    fn value_of(&mut self, holder: &Holder<'_>) -> Traced<Value> {
        match &holder.object.representation {
            BindingRepresentation::ActiveBinding => {
                self.report(Finding::UnknownCode(
                    format!("the active binding `{}`", holder.label).into(),
                ));
                Ok(Value::unknown())
            }
            BindingRepresentation::Delayed { expression } => {
                let code = self.source_code(holder.owner, &holder.key, &holder.label, expression);
                let Some(Code::Function(function)) = code else {
                    return Ok(self.unreadable(&holder.label));
                };
                let environment =
                    self.environment_labelled(holder.owner, &expression.environment)?;
                self.force(&Arc::new(Promise {
                    code: function.body.clone(),
                    environment,
                    frame: self.frame,
                }))
            }
            BindingRepresentation::Promise { forced: false } => Ok(self.unreadable(&holder.label)),
            _ => self.import(holder, &holder.object.value, &MemberPath::root()),
        }
    }

    pub(super) fn unreadable(&mut self, what: &str) -> Value {
        self.report(Finding::UnknownCode(format!("`{what}`").into()));
        self.unfollowed()
    }

    fn import(
        &mut self,
        holder: &Holder<'_>,
        stored: &StoredValue,
        path: &MemberPath,
    ) -> Traced<Value> {
        let value = match stored {
            StoredValue::Known(value) => value,
            StoredValue::Opaque { classes: None } => return Ok(Value::unknown()),
            StoredValue::Opaque {
                classes: Some(classes),
            } => return Ok(Object::holding(classes.clone(), Value::unknown()).into()),
        };
        if is_data(value) {
            return Ok(value.clone().into());
        }
        if value.data == ValueData::UnsentVector && value.attributes.is_empty() {
            return Ok(Value::plain());
        }
        let mut attributes = Value::impossible();
        let mut names = None;
        for (position, (name, attribute)) in value.attributes.iter().enumerate() {
            if name == "class" {
                continue;
            }
            let step = MemberStep::Attribute {
                position: std::num::NonZeroUsize::MIN.saturating_add(position),
                name: name.as_str().into(),
            };
            let imported = self.import(holder, attribute, &path.child(step))?;
            if name == "names" {
                names = attribute.known().and_then(|names| match &names.data {
                    ValueData::Character(names) => Some(names.clone()),
                    _ => None,
                });
            } else {
                attributes = self.domain.join(&attributes, &imported);
            }
        }
        let Some(classes) = value.classes() else {
            return Ok(Value::unknown());
        };
        Ok(match &value.data {
            ValueData::Symbol(name) => Part::Code(Code::Name(name.clone())).into(),
            ValueData::Code(text) => {
                match self.text_code(holder.owner, &holder.key, &holder.label, text) {
                    Some(code) => Part::Code(code).into(),
                    None => self.unreadable(&holder.label),
                }
            }
            ValueData::Environment(label) => {
                let environment = self.environment_labelled(holder.owner, label)?;
                if !classes.is_empty() {
                    self.environments.add_class(environment, classes);
                }
                if !attributes.is_impossible() {
                    self.environments
                        .hold_attribute(&self.domain, environment, &attributes);
                }
                environment.into()
            }
            ValueData::Primitive(name) => Part::Installed(Owner::Base, name.as_str().into()).into(),
            ValueData::Function(at) => {
                let source = if at.is_root() {
                    holder.object.closure.clone()
                } else {
                    holder
                        .object
                        .embedded_closures
                        .iter()
                        .find(|closure| closure.path == *at)
                        .map(|closure| ClosureSource {
                            environment: closure.environment.clone(),
                            source: Arc::clone(&closure.source),
                        })
                };
                let Some(source) = source else {
                    return Ok(self.unreadable(&holder.label));
                };
                let key = if at.is_root() {
                    holder.key.clone()
                } else {
                    SourceKey::Closure {
                        owner: Box::new(holder.key.clone()),
                        path: at.clone(),
                        environment: source.environment.clone(),
                    }
                };
                let environment = self.environment_labelled(holder.owner, &source.environment)?;
                match self.source_code(holder.owner, &key, &holder.label, &source) {
                    Some(Code::Function(code)) => Part::Function(Arc::new(Closure {
                        code,
                        environment,
                        label: holder.label.clone(),
                        classes,
                        attributes,
                    }))
                    .into(),
                    _ => self.unreadable(&holder.label),
                }
            }
            ValueData::List(parts) => {
                let mut elements = Vec::new();
                for (index, part) in parts.iter().enumerate() {
                    let step =
                        MemberStep::Element(std::num::NonZeroUsize::MIN.saturating_add(index));
                    let name = names
                        .as_ref()
                        .and_then(|names| names.get(index).cloned().flatten())
                        .filter(|name| !name.is_empty());
                    elements.push((name, self.import(holder, part, &path.child(step))?));
                }
                self.domain.settled(Object {
                    classes,
                    contents: Contents::Ordered(elements),
                    attributes,
                })
            }
            _ => Object {
                classes,
                contents: Contents::Unlisted(Value::plain()),
                attributes,
            }
            .into(),
        })
    }

    pub(super) fn source_code(
        &mut self,
        owner: Owner,
        key: &SourceKey,
        label: &Atom,
        source: &ClosureSource,
    ) -> Option<Code> {
        let read = self.text_code(owner, key, label, &source.source);
        match read {
            Some(Code::Call(assignment)) => assignment
                .arguments
                .get(1)
                .and_then(|argument| argument.value.clone()),
            _ => None,
        }
    }

    fn text_code(
        &mut self,
        owner: Owner,
        key: &SourceKey,
        label: &Atom,
        text: &str,
    ) -> Option<Code> {
        let place = (owner, key.clone(), Atom::from(text));
        if let Some(known) = self.code.get(&place) {
            return known.clone();
        }
        let source = self
            .sources
            .add(self.package_name(owner).as_str(), key.clone(), text);
        self.origins.push((owner, label.clone()));
        let read = read_code(source, text)
            .ok()
            .and_then(|mut expressions| expressions.pop());
        self.code.insert(place, read.clone());
        read
    }

    pub(super) fn installed_function(
        &mut self,
        owner: Owner,
        name: &str,
    ) -> Traced<Option<Arc<Closure>>> {
        let key = (owner, BindingName::from(name));
        if let Some(known) = self.closures.get(&key) {
            return Ok(known.clone());
        }
        let Some(object) = self.installed_object(owner, name)? else {
            return Ok(None);
        };
        let holder = Holder {
            owner,
            key: SourceKey::Binding(key.1.clone()),
            label: name.into(),
            object: &object,
        };
        let closure = match self.value_of(&holder)?.parts() {
            [Part::Function(closure)] => Some(Arc::clone(closure)),
            _ => None,
        };
        self.closures.insert(key, closure.clone());
        Ok(closure)
    }

    pub(super) fn primitive_name(&mut self, name: &str) -> Traced<Option<Atom>> {
        let object = self.installed_object(Owner::Base, name)?;
        Ok(object.and_then(|object| match &object.value.known()?.data {
            ValueData::Primitive(primitive) => Some(primitive.clone()),
            _ => None,
        }))
    }

    fn private_value(
        &mut self,
        package: PackageId,
        label: &EnvironmentLabel,
        name: &str,
    ) -> Traced<Option<Value>> {
        let Some(environment) = self
            .private_environments
            .get(&(package, label.clone()))
            .cloned()
        else {
            return Ok(Some(Value::unknown()));
        };
        let Some(binding) = environment.bindings.get(name) else {
            return Ok(None);
        };
        self.value_of(&Holder {
            owner: Owner::Package(package),
            key: SourceKey::Private {
                environment: label.clone(),
                binding: name.into(),
            },
            label: name.into(),
            object: &binding.object,
        })
        .map(Some)
    }

    fn imported_value(&mut self, package: PackageId, name: &str) -> Traced<Option<Value>> {
        let known = self
            .imported
            .get(&package)
            .and_then(|names| names.get(name));
        let imported = match known {
            Some(known) => known.clone(),
            None => {
                let imported = self.resolve_import(package, name)?;
                self.imported
                    .entry(package)
                    .or_default()
                    .insert(name.into(), imported.clone());
                imported
            }
        };
        match imported {
            Imported::NativeSymbol => Ok(Some(
                Object::holding(vec!["NativeSymbolInfo".into()], Value::plain()).into(),
            )),
            Imported::From(owner, binding) => self.member_of_namespace(owner, &binding),
            Imported::FromUnknown => Ok(Some(Value::unknown())),
            Imported::Nothing => Ok(None),
        }
    }

    fn resolve_import(&self, package: PackageId, name: &str) -> Traced<Imported> {
        use crate::syntax::NamespaceImportResolution;
        let index = self.state.packages.index(package)?;
        if index
            .dynlibs
            .iter()
            .any(|component| component.bindings().any(|symbol| symbol.binding == *name))
        {
            return Ok(Imported::NativeSymbol);
        }
        let image = PackageImage {
            index,
            bindings: Default::default(),
            private_environments: Default::default(),
        };
        let imports = self.state.namespace_imports(package, &image)?;
        Ok(match imports.resolve(name) {
            NamespaceImportResolution::Imported {
                package, binding, ..
            } => match self.owner_named(&package)? {
                Some(owner) => Imported::From(owner, binding),
                None => Imported::FromUnknown,
            },
            NamespaceImportResolution::MissingImportAll { .. } => Imported::FromUnknown,
            NamespaceImportResolution::BaseFallback => Imported::Nothing,
        })
    }

    pub(super) fn member_of_namespace(
        &mut self,
        owner: Owner,
        name: &str,
    ) -> Traced<Option<Value>> {
        let namespace = self.namespace(owner);
        if let Some(value) = self.own_value(namespace, name)? {
            return Ok(Some(value));
        }
        match owner {
            Owner::Base => Ok(None),
            Owner::Package(package) => self.imported_value(package, name),
        }
    }

    pub(super) fn exported_value(&mut self, owner: Owner, name: &str) -> Traced<Option<Value>> {
        let Owner::Package(package) = owner else {
            return self.member_of_namespace(owner, name);
        };
        let index = self.state.packages.index(package)?;
        let binding = index
            .exports
            .get(name)
            .map_or_else(|| BindingName::from(name), Clone::clone);
        self.member_of_namespace(owner, &binding)
    }

    pub(super) fn own_value(
        &mut self,
        environment: EnvironmentId,
        name: &str,
    ) -> Traced<Option<Value>> {
        let place = self.environments.place(environment).clone();
        let stored = match place {
            Place::Outside | Place::CallersOf(_) => return Ok(Some(Value::unknown())),
            Place::Namespace(package) => self.installed_value(Owner::Package(package), name)?,
            Place::Base => self.installed_value(Owner::Base, name)?,
            Place::Private(package, label) => self.private_value(package, &label, name)?,
            Place::Global | Place::Empty | Place::Frame(_) | Place::Created(..) => None,
        };
        let computed = self.run_active_binding(environment, name, &[])?;
        let held = self.environments.variable(environment, name);
        if held.openness == Openness::MayHoldAnything {
            return Ok(Some(Value::unknown()));
        }
        let unnamed = held.under_unknown_names.clone();
        let binding = held.binding.cloned();
        let value = match (held.current, binding) {
            (Some(super::environment::Current::Value(value)), _) => Some(value),
            (Some(super::environment::Current::Argument), Some(binding)) => {
                Some(self.settle(&binding, false)?)
            }
            (_, Some(binding)) => {
                let settled = self.settle(&binding, true)?;
                Some(self.domain.join(&settled, &unnamed))
            }
            (_, None) => (!unnamed.is_impossible()).then_some(unnamed),
        };
        Ok([stored, value, computed]
            .into_iter()
            .flatten()
            .reduce(|known, value| self.domain.join(&known, &value)))
    }

    pub(super) fn run_active_binding(
        &mut self,
        environment: EnvironmentId,
        name: &str,
        arguments: &[Argument],
    ) -> Traced<Option<Value>> {
        let Some(function) = self.environments.computed_by(environment, name).cloned() else {
            return Ok(None);
        };
        let site = Site {
            span: self.site_running.clone(),
            detail: format!("active binding {name}").into(),
        };
        let global = self.global();
        self.call_value(&function, arguments, global, &site)
            .map(Some)
    }

    fn settle(&mut self, binding: &Binding, with_assignments: bool) -> Traced<Value> {
        let mut value = if with_assignments {
            binding.value.clone()
        } else {
            binding.argument.clone()
        };
        for slot in &binding.slots {
            self.use_slot(*slot);
        }
        for promise in &binding.promises {
            let forced = self.force(promise)?;
            value = self.domain.join(&value, &forced);
        }
        Ok(value)
    }

    pub(super) fn is_certain(&self, environment: EnvironmentId, name: &str) -> bool {
        if self.environments.is_removed(environment, name) {
            return false;
        }
        match self.environments.place(environment) {
            Place::Frame(_) | Place::Created(..) => {
                self.environments.is_assigned(environment, name)
                    || self.environments.is_argument(environment, name)
            }
            _ => true,
        }
    }

    pub(super) fn lookup(
        &mut self,
        start: EnvironmentId,
        name: &str,
        only_functions: bool,
    ) -> Traced<Option<Value>> {
        let mut found: Option<Value> = None;
        let mut next = Some(start);
        while let Some(environment) = next {
            let place = self.environments.place(environment).clone();
            let mut value = self.own_value(environment, name)?;
            if value.is_none()
                && let Place::Namespace(package) = place
            {
                value = self.imported_value(package, name)?;
            }
            if let Some(value) = value {
                if value.is_impossible() {
                    if self.is_certain(environment, name) {
                        return Ok(Some(found.unwrap_or_default()));
                    }
                } else {
                    let usable = if only_functions {
                        value.functions()
                    } else {
                        value.clone()
                    };
                    let settles = if only_functions {
                        !value.may_be_anything() && usable.is_same_as(&value)
                            || value.may_be_anything()
                    } else {
                        true
                    };
                    if !usable.is_impossible() {
                        found = Some(match found {
                            Some(known) => self.domain.join(&known, &usable),
                            None => usable,
                        });
                    }
                    if settles && self.is_certain(environment, name) {
                        return Ok(found);
                    }
                }
            }
            next = self.environments.parent(environment);
            if next.is_none() && place == Place::Global && only_functions {
                let attached = self
                    .installed_value(Owner::Base, name)?
                    .map_or_else(Value::unknown, |base| {
                        self.domain.join(&base, &Value::unknown())
                    });
                found = Some(match found {
                    Some(known) => self.domain.join(&known, &attached),
                    None => attached,
                });
            }
        }
        Ok(found)
    }

    pub(super) fn require_methods_of(&mut self, owner: Owner) -> Traced<()> {
        let Owner::Package(package) = owner else {
            return Ok(());
        };
        if self.state.packages.is_platform(package) || self.methods.packages.contains(&package) {
            return Ok(());
        }
        self.found_packages.insert(package);
        Err(Stop::Restart)
    }

    pub(super) fn clean_options(&mut self) -> Traced<Arc<BTreeMap<Atom, Value>>> {
        if let Some(known) = &self.clean_options {
            return Ok(Arc::clone(known));
        }
        let mut options = BTreeMap::new();
        let stored = self.installed_object(Owner::Base, ".Options")?;
        if let Some(list) = stored.as_ref().and_then(|object| object.value.known()) {
            let names = list.attribute("names").and_then(StoredValue::known);
            if let (ValueData::List(values), Some(ValueData::Character(names))) =
                (&list.data, names.map(|names| &names.data))
            {
                for (name, value) in names.iter().flatten().zip(values) {
                    let is_plain = value
                        .known()
                        .is_some_and(|value| is_data(value) && value.attribute("class").is_none());
                    let value = if is_plain {
                        Value::plain()
                    } else {
                        Value::unknown()
                    };
                    options.insert(name.clone(), value);
                }
            }
        }
        let options = Arc::new(options);
        self.clean_options = Some(Arc::clone(&options));
        Ok(options)
    }

    pub(super) fn code_of(&self, argument: &Argument) -> Option<Code> {
        match &argument.content {
            Content::Waiting(promise) => Some(promise.code.clone()),
            Content::Known(value) => constant_code(value.sole_constant()?),
            Content::Passed(..) | Content::AnyNumberOf(_) | Content::Empty => None,
        }
    }
}

pub(super) fn constant_code(value: &KnownValue) -> Option<Code> {
    if !value.attributes.is_empty() {
        return None;
    }
    Some(match &value.data {
        ValueData::Null => Code::Null,
        ValueData::Logical(values) => Code::Logical(*sole(values)?),
        ValueData::Integer(values) => Code::Integer(*sole(values)?),
        ValueData::Double(values) => Code::Double(*sole(values)?),
        ValueData::Character(values) => Code::Character(sole(values)?.clone()),
        _ => return None,
    })
}

fn sole<T>(values: &[T]) -> Option<&T> {
    match values {
        [only] => Some(only),
        _ => None,
    }
}

fn is_data(value: &KnownValue) -> bool {
    let data = match &value.data {
        ValueData::Null
        | ValueData::Logical(_)
        | ValueData::Integer(_)
        | ValueData::Double(_)
        | ValueData::Character(_) => true,
        ValueData::List(parts) => parts.iter().all(|part| part.known().is_some_and(is_data)),
        _ => false,
    };
    data && value
        .attributes
        .iter()
        .all(|(_, attribute)| attribute.known().is_some_and(is_data))
}

#[derive(Clone)]
pub(super) enum Imported {
    NativeSymbol,
    From(Owner, BindingName),
    FromUnknown,
    Nothing,
}

impl DispatchClasses {
    pub(super) fn settled(&self, object: Object) -> Value {
        self.join(&object.into(), &Value::impossible())
    }
}

impl From<crate::Error> for Stop {
    fn from(error: crate::Error) -> Self {
        Self::Failed(error)
    }
}
