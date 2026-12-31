use crate::package::{
    BindingName, ClassName, DispatchObservation, EnvironmentLabel, MemberPath, PackageIndex,
    StoredValue,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::num::NonZeroUsize;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum BindingOrigin {
    Code,
    Sysdata,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum ObjectKind {
    Closure,
    Null,
    Logical,
    Integer,
    Double,
    Complex,
    Character,
    Raw,
    Symbol,
    List,
    Pairlist,
    Language,
    Expression,
    Environment,
    Builtin,
    Special,
    Promise,
    ActiveBinding,
    Altrep,
    ExternalPointer,
    WeakReference,
    Unsupported(UnsupportedObject),
    Unavailable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum UnsupportedObject {
    SexpType(u32),
    DepthLimit,
}

impl fmt::Display for UnsupportedObject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SexpType(code) => write!(f, "SEXPTYPE {code}"),
            Self::DepthLimit => f.write_str("depth"),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ObjectIssue {
    pub path: MemberPath,
    pub kind: ObjectIssueKind,
    pub detail: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectIssueKind {
    Altrep,
    EnvironmentIdentity,
    ExternalPointer,
    ObjectDepth,
    UnforcedPromise,
    WeakReference,
    SourceMismatch,
    NonData,
    UnsupportedKind,
}

impl fmt::Display for ObjectIssueKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Altrep => "altrep",
            Self::EnvironmentIdentity => "environment_identity",
            Self::ExternalPointer => "external_pointer",
            Self::ObjectDepth => "object_depth",
            Self::UnforcedPromise => "unforced_promise",
            Self::WeakReference => "weak_reference",
            Self::SourceMismatch => "source_mismatch",
            Self::NonData => "non_data",
            Self::UnsupportedKind => "unsupported_kind",
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ClosureSource {
    pub source: Arc<str>,
    pub environment: EnvironmentLabel,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EmbeddedClosureSource {
    pub path: MemberPath,
    pub source: Arc<str>,
    pub environment: EnvironmentLabel,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EmbeddedEnvironmentRef {
    pub path: MemberPath,
    pub environment: EnvironmentLabel,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BindingRepresentation {
    Value,
    LazyLoadPromise,
    Promise { forced: bool },
    Delayed { expression: ClosureSource },
    ActiveBinding,
    Altrep { class: String },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CodeForm {
    Function,
    Delayed,
}

#[derive(Clone, Copy, Debug)]
pub struct Definition<'a> {
    pub form: CodeForm,
    pub source: &'a ClosureSource,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum HeldClasses {
    Unknown,
    Known(BTreeSet<ClassName>),
}

impl HeldClasses {
    pub fn none() -> Self {
        Self::Known(BTreeSet::new())
    }

    pub fn absorb(&mut self, other: Self) {
        match (&mut *self, other) {
            (Self::Known(known), Self::Known(other)) => known.extend(other),
            (Self::Unknown, _) => {}
            (_, Self::Unknown) => *self = Self::Unknown,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ObjectImage {
    pub has_attributes: bool,
    pub source_alters_closure: bool,
    pub representation: BindingRepresentation,
    #[serde(default)]
    pub classes: Vec<ClassName>,
    pub value: StoredValue,
    pub held_classes: HeldClasses,
    pub holds_s4: bool,
    pub object_kind: ObjectKind,
    pub closure: Option<ClosureSource>,
    pub environment: Option<EnvironmentLabel>,
    pub embedded_closures: Vec<EmbeddedClosureSource>,
    pub uniquely_named_closures: BTreeMap<BindingName, NonZeroUsize>,
    pub embedded_environments: Vec<EmbeddedEnvironmentRef>,
    pub primitive_dispatch: Vec<DispatchObservation>,
    pub issues: Vec<ObjectIssue>,
}

impl ObjectImage {
    pub(crate) fn validate(&self) -> Result<(), &'static str> {
        match (&self.object_kind, &self.closure, &self.environment) {
            (ObjectKind::Closure, Some(closure), Some(environment))
                if &closure.environment == environment => {}
            (ObjectKind::Environment, None, Some(_)) => {}
            (ObjectKind::Closure | ObjectKind::Environment, _, _) => {
                return Err("missing or contradictory object enclosure");
            }
            (_, None, None) => {}
            _ => return Err("non-enclosed object carries a closure or environment"),
        }
        match &self.representation {
            BindingRepresentation::ActiveBinding
                if self.object_kind != ObjectKind::ActiveBinding =>
            {
                return Err("active binding representation has a different object kind");
            }
            BindingRepresentation::Altrep { .. } if self.object_kind != ObjectKind::Altrep => {
                return Err("ALTREP representation has a different object kind");
            }
            BindingRepresentation::Promise { forced: false }
            | BindingRepresentation::Delayed { .. }
                if self.object_kind != ObjectKind::Promise =>
            {
                return Err("unforced promise representation has a different object kind");
            }
            _ => {}
        }
        let mut paths = std::collections::HashSet::new();
        for path in self
            .embedded_closures
            .iter()
            .map(|closure| &closure.path)
            .chain(
                self.embedded_environments
                    .iter()
                    .map(|environment| &environment.path),
            )
        {
            if path.is_root() || !paths.insert(path) {
                return Err("embedded object locations are empty or duplicated");
            }
        }
        Ok(())
    }

    pub fn is_function(&self) -> bool {
        matches!(
            self.object_kind,
            ObjectKind::Closure | ObjectKind::Builtin | ObjectKind::Special
        )
    }

    pub fn is_value(&self) -> bool {
        !self.is_function()
            && !matches!(
                self.object_kind,
                ObjectKind::Promise
                    | ObjectKind::ActiveBinding
                    | ObjectKind::Unsupported(_)
                    | ObjectKind::Unavailable
            )
    }

    pub fn closures_run_by_calling(&self, member: &str) -> Option<Vec<&EmbeddedClosureSource>> {
        let position = *self.uniquely_named_closures.get(member)?;
        let holds_other_code = !self.primitive_dispatch.is_empty()
            || self
                .embedded_environments
                .iter()
                .any(|reference| reference.path.is_within_element(position));
        (self.object_kind == ObjectKind::List && !holds_other_code).then(|| {
            self.embedded_closures
                .iter()
                .filter(|closure| closure.path.is_within_element(position))
                .collect()
        })
    }

    pub fn definition(&self) -> Option<Definition<'_>> {
        match (&self.closure, &self.representation) {
            (Some(closure), _) => Some(Definition {
                form: CodeForm::Function,
                source: closure,
            }),
            (None, BindingRepresentation::Delayed { expression }) => Some(Definition {
                form: CodeForm::Delayed,
                source: expression,
            }),
            (None, _) => None,
        }
    }

    pub fn closure_sources(&self) -> impl Iterator<Item = &str> {
        self.definition()
            .into_iter()
            .map(|definition| definition.source)
            .map(|closure| closure.source.as_ref())
            .chain(
                self.embedded_closures
                    .iter()
                    .map(|closure| closure.source.as_ref()),
            )
    }

    pub fn absorb_members(&mut self, member: ObjectImage) {
        self.embedded_closures.extend(member.embedded_closures);
        self.embedded_environments
            .extend(member.embedded_environments);
        self.issues.extend(member.issues);
        self.primitive_dispatch.extend(member.primitive_dispatch);
        self.held_classes.absorb(member.held_classes);
        self.holds_s4 |= member.holds_s4;
    }

    pub fn environment_labels(&self) -> impl Iterator<Item = &EnvironmentLabel> {
        self.closure
            .iter()
            .map(|closure| &closure.environment)
            .chain(&self.environment)
            .chain(
                self.embedded_closures
                    .iter()
                    .map(|closure| &closure.environment),
            )
            .chain(
                self.embedded_environments
                    .iter()
                    .map(|reference| &reference.environment),
            )
    }

    pub fn of_kind(representation: BindingRepresentation, object_kind: ObjectKind) -> Self {
        Self {
            has_attributes: false,
            source_alters_closure: false,
            representation,
            classes: Vec::new(),
            held_classes: match object_kind {
                ObjectKind::ActiveBinding
                | ObjectKind::Promise
                | ObjectKind::Unavailable
                | ObjectKind::Unsupported(_) => HeldClasses::Unknown,
                _ => HeldClasses::none(),
            },
            value: StoredValue::unknown(),
            holds_s4: false,
            object_kind,
            closure: None,
            environment: None,
            embedded_closures: Vec::new(),
            uniquely_named_closures: BTreeMap::new(),
            embedded_environments: Vec::new(),
            primitive_dispatch: Vec::new(),
            issues: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BindingImage {
    pub name: BindingName,
    pub origin: BindingOrigin,
    #[serde(flatten)]
    pub object: ObjectImage,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PrivateBindingImage {
    pub name: BindingName,
    #[serde(flatten)]
    pub object: ObjectImage,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PrivateEnvironmentImage {
    pub id: EnvironmentLabel,
    pub parent: EnvironmentLabel,
    pub bindings: HashMap<BindingName, PrivateBindingImage>,
}

#[derive(Clone, Debug)]
pub struct PackageImage {
    pub index: Arc<PackageIndex>,
    pub bindings: HashMap<BindingName, Arc<BindingImage>>,
    pub private_environments: HashMap<EnvironmentLabel, Arc<PrivateEnvironmentImage>>,
}

impl PackageImage {
    pub fn binding(&self, name: &str) -> Option<&BindingImage> {
        self.bindings.get(name).map(AsRef::as_ref)
    }

    pub fn private_environment(&self, id: &EnvironmentLabel) -> Option<&PrivateEnvironmentImage> {
        self.private_environments.get(id).map(AsRef::as_ref)
    }

    pub fn private_binding(
        &self,
        environment: &EnvironmentLabel,
        name: &str,
    ) -> Option<&PrivateBindingImage> {
        self.private_environment(environment)?.bindings.get(name)
    }
}

pub(crate) fn reachable_environment_labels<'a>(
    image: &PackageImage,
    objects: impl IntoIterator<Item = &'a ObjectImage>,
) -> std::collections::BTreeSet<EnvironmentLabel> {
    let mut labels = objects
        .into_iter()
        .flat_map(|object| object.environment_labels().cloned())
        .collect::<std::collections::BTreeSet<_>>();
    let mut pending = labels.iter().cloned().collect::<Vec<_>>();
    while let Some(label) = pending.pop() {
        let Some(private) = image.private_environment(&label) else {
            continue;
        };
        let reached = std::iter::once(&private.parent).chain(
            private
                .bindings
                .values()
                .flat_map(|binding| binding.object.environment_labels()),
        );
        for reached in reached {
            if labels.insert(reached.clone()) {
                pending.push(reached.clone());
            }
        }
    }
    labels
}
