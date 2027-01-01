use super::environment::EnvironmentId;
use crate::package::{Atom, BindingName, ClassName, KnownValue, PackageId, ValueData};
use crate::syntax::code::{Code, FunctionCode};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

const DISTINCT_CONSTANTS: usize = 6;
const DISTINCT_PARTS: usize = 60;
const DEEPEST_OBJECT: usize = 3;
const LARGEST_VALUE: usize = 1_000;

#[derive(Clone, Debug)]
pub(super) struct ClassSet(Arc<(u64, BTreeSet<ClassName>)>);

impl From<BTreeSet<ClassName>> for ClassSet {
    fn from(classes: BTreeSet<ClassName>) -> Self {
        let mut hasher = std::hash::DefaultHasher::new();
        classes.hash(&mut hasher);
        Self(Arc::new((hasher.finish(), classes)))
    }
}

impl std::ops::Deref for ClassSet {
    type Target = BTreeSet<ClassName>;

    fn deref(&self) -> &Self::Target {
        &self.0.1
    }
}

impl PartialEq for ClassSet {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0 == other.0
    }
}

impl Eq for ClassSet {}

impl Hash for ClassSet {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.0.hash(state);
    }
}

#[derive(Clone, Copy)]
pub(super) enum HeldClasses<'a> {
    All(&'a ClassSet),
    Of(&'a [ClassName]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) enum Owner {
    Base,
    Package(PackageId),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Beyond {
    #[default]
    Nothing,
    Anything,
    AnythingForGood,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub(super) struct Value {
    parts: Vec<Part>,
    beyond: Beyond,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Part {
    Constant(Arc<KnownValue>),
    Code(Code),
    AnyCode,
    Plain,
    Inert(ClassSet),
    Object(Arc<Object>),
    Function(Arc<Closure>),
    Installed(Owner, BindingName),
    Environment(EnvironmentId),
    RoutineAddress(PackageId),
    Unfollowed,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Object {
    pub(super) classes: Vec<ClassName>,
    pub(super) contents: Contents,
    pub(super) attributes: Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Contents {
    Ordered(Vec<(Option<Atom>, Value)>),
    Mixed {
        fields: BTreeMap<Atom, Value>,
        rest: Value,
    },
    Unlisted(Value),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Closure {
    pub(super) code: Arc<FunctionCode>,
    pub(super) environment: EnvironmentId,
    pub(super) label: Atom,
    pub(super) classes: Vec<ClassName>,
    pub(super) attributes: Value,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Truth {
    pub(super) may_hold: bool,
    pub(super) may_fail: bool,
}

#[derive(Debug, Default)]
pub(super) struct DispatchClasses(pub(super) BTreeSet<ClassName>, RefCell<HashSet<ClassSet>>);

impl From<BTreeSet<ClassName>> for DispatchClasses {
    fn from(classes: BTreeSet<ClassName>) -> Self {
        Self(classes, RefCell::default())
    }
}

impl Value {
    pub(super) fn impossible() -> Self {
        Self::default()
    }

    pub(super) fn unknown() -> Self {
        Self {
            parts: Vec::new(),
            beyond: Beyond::Anything,
        }
    }

    pub(super) fn known_parts(&self) -> Self {
        Self {
            parts: self.parts.clone(),
            beyond: Beyond::Nothing,
        }
    }

    pub(super) fn plain() -> Self {
        Part::Plain.into()
    }

    pub(super) fn unfollowed() -> Self {
        Part::Unfollowed.into()
    }

    pub(super) fn is_unfollowed(&self) -> bool {
        !self.may_be_anything() && self.parts.contains(&Part::Unfollowed)
    }

    pub(super) fn holds_unfollowed(&self) -> bool {
        self.parts.iter().any(|part| match part {
            Part::Unfollowed => true,
            Part::Object(object) => {
                object.attributes.holds_unfollowed()
                    || object
                        .contents
                        .values()
                        .into_iter()
                        .any(Self::holds_unfollowed)
            }
            _ => false,
        })
    }

    pub(super) fn null() -> Self {
        KnownValue::null().into()
    }

    pub(super) fn logical(value: bool) -> Self {
        KnownValue::logical(value).into()
    }

    pub(super) fn string(value: impl Into<Atom>) -> Self {
        KnownValue::string(value).into()
    }

    pub(super) fn strings(values: impl IntoIterator<Item = Atom>) -> Self {
        KnownValue::plain(ValueData::Character(values.into_iter().map(Some).collect())).into()
    }

    pub(super) fn base_data() -> Self {
        Part::Inert(BTreeSet::new().into()).into()
    }

    pub(super) fn either() -> Self {
        Self {
            parts: vec![
                Part::Constant(Arc::new(KnownValue::logical(true))),
                Part::Constant(Arc::new(KnownValue::logical(false))),
            ],
            beyond: Beyond::Nothing,
        }
    }

    pub(super) fn is_impossible(&self) -> bool {
        self.parts.is_empty() && !self.may_be_anything()
    }

    pub(super) fn may_be_anything(&self) -> bool {
        self.beyond != Beyond::Nothing
    }

    pub(super) fn parts(&self) -> &[Part] {
        &self.parts
    }

    pub(super) fn is_same_as(&self, other: &Self) -> bool {
        self.beyond == other.beyond
            && self.parts.len() == other.parts.len()
            && self.parts.iter().all(|part| other.parts.contains(part))
    }

    pub(super) fn only_constants(&self) -> Option<Vec<&Arc<KnownValue>>> {
        if self.may_be_anything() || self.parts.is_empty() {
            return None;
        }
        self.parts
            .iter()
            .map(|part| match part {
                Part::Constant(value) => Some(value),
                _ => None,
            })
            .collect()
    }

    pub(super) fn sole_constant(&self) -> Option<&Arc<KnownValue>> {
        match self.only_constants()?.as_slice() {
            [value] => Some(value),
            _ => None,
        }
    }

    pub(super) fn only_strings(&self) -> Option<Vec<Atom>> {
        self.only_constants()?
            .into_iter()
            .map(|value| value.single_string().cloned())
            .collect()
    }

    pub(super) fn environments(&self) -> Vec<EnvironmentId> {
        self.parts
            .iter()
            .filter_map(|part| match part {
                Part::Environment(environment) => Some(*environment),
                _ => None,
            })
            .collect()
    }

    pub(super) fn only_environments(&self) -> Option<Vec<EnvironmentId>> {
        let environments = self.environments();
        (!self.may_be_anything() && environments.len() == self.parts.len()).then_some(environments)
    }

    pub(super) fn functions(&self) -> Self {
        Self {
            parts: self
                .parts
                .iter()
                .filter(|part| part.is_function() || **part == Part::Unfollowed)
                .cloned()
                .collect(),
            beyond: self.beyond,
        }
    }

    pub(super) fn holds_code(&self) -> bool {
        self.parts
            .iter()
            .any(|part| matches!(part, Part::Code(_) | Part::AnyCode))
    }

    pub(super) fn without_code(&self) -> Self {
        let mut without = self.clone();
        without
            .parts
            .retain(|part| !matches!(part, Part::Code(_) | Part::AnyCode));
        without
    }

    pub(super) fn without_environments(&self) -> Self {
        let mut without = self.clone();
        without
            .parts
            .retain(|part| !matches!(part, Part::Environment(_)));
        without
    }

    pub(super) fn truth(&self) -> Truth {
        let mut truth = Truth {
            may_hold: self.may_be_anything(),
            may_fail: self.may_be_anything(),
        };
        for part in &self.parts {
            let known = match part {
                Part::Constant(value) => match condition(value) {
                    Condition::Is(value) => Some(value),
                    Condition::Error => continue,
                    Condition::Unknown => None,
                },
                Part::Plain
                | Part::AnyCode
                | Part::Inert(_)
                | Part::Object(_)
                | Part::Unfollowed => None,
                Part::RoutineAddress(_)
                | Part::Code(_)
                | Part::Function(_)
                | Part::Installed(..)
                | Part::Environment(_) => {
                    continue;
                }
            };
            truth.may_hold |= known != Some(false);
            truth.may_fail |= known != Some(true);
        }
        truth
    }
}

enum Condition {
    Is(bool),
    Error,
    Unknown,
}

fn condition(value: &KnownValue) -> Condition {
    let first = match &value.data {
        ValueData::Logical(values) => values.first().copied().flatten(),
        ValueData::Integer(values) => values.first().copied().flatten().map(|value| value != 0),
        ValueData::Double(values) => values
            .first()
            .map(|value| value.value())
            .filter(|value| !value.is_nan())
            .map(|value| value != 0.0),
        ValueData::Character(_) => return Condition::Unknown,
        _ => None,
    };
    first.map_or(Condition::Error, Condition::Is)
}

impl From<Part> for Value {
    fn from(part: Part) -> Self {
        Self {
            parts: vec![part],
            beyond: Beyond::Nothing,
        }
    }
}

impl From<KnownValue> for Value {
    fn from(value: KnownValue) -> Self {
        Part::Constant(Arc::new(value)).into()
    }
}

impl From<Object> for Value {
    fn from(object: Object) -> Self {
        Part::Object(Arc::new(object)).into()
    }
}

impl From<EnvironmentId> for Value {
    fn from(environment: EnvironmentId) -> Self {
        Part::Environment(environment).into()
    }
}

impl From<Truth> for Value {
    fn from(truth: Truth) -> Self {
        match (truth.may_hold, truth.may_fail) {
            (true, true) => Self::either(),
            (true, false) => Self::logical(true),
            (false, true) => Self::logical(false),
            (false, false) => Self::impossible(),
        }
    }
}

impl Part {
    pub(super) fn is_function(&self) -> bool {
        matches!(self, Self::Function(_) | Self::Installed(..))
    }

    pub(super) fn is_list(&self) -> Option<bool> {
        match self {
            Self::Constant(value) => Some(matches!(value.data, ValueData::List(_))),
            Self::Object(object) => match object.contents {
                Contents::Ordered(_) | Contents::Mixed { .. } => Some(true),
                Contents::Unlisted(_) => None,
            },
            Self::Plain | Self::AnyCode | Self::Inert(_) | Self::Unfollowed => None,
            Self::RoutineAddress(_)
            | Self::Code(_)
            | Self::Function(_)
            | Self::Installed(..)
            | Self::Environment(_) => Some(false),
        }
    }
}

impl Object {
    pub(super) fn list(contents: Contents) -> Self {
        Self {
            classes: Vec::new(),
            contents,
            attributes: Value::impossible(),
        }
    }

    pub(super) fn holding(classes: Vec<ClassName>, held: Value) -> Self {
        Self {
            classes,
            contents: Contents::Unlisted(held),
            attributes: Value::impossible(),
        }
    }
}

impl Contents {
    pub(super) fn values(&self) -> Vec<&Value> {
        match self {
            Self::Ordered(elements) => elements.iter().map(|(_, value)| value).collect(),
            Self::Mixed { fields, rest } => fields.values().chain([rest]).collect(),
            Self::Unlisted(held) => vec![held],
        }
    }
}

impl DispatchClasses {
    pub(super) fn matter<'a>(
        &'a self,
        classes: &'a [ClassName],
    ) -> impl Iterator<Item = &'a ClassName> {
        classes.iter().filter(|class| self.0.contains(*class))
    }

    pub(super) fn join_all(&self, values: impl IntoIterator<Item = Value>) -> Value {
        values
            .into_iter()
            .fold(Value::impossible(), |joined, value| {
                self.join(&joined, &value)
            })
    }

    pub(super) fn join(&self, left: &Value, right: &Value) -> Value {
        if right.is_impossible() || left == right {
            return left.clone();
        }
        if left.is_impossible() {
            return right.clone();
        }
        if left.beyond == Beyond::AnythingForGood {
            return left.clone();
        }
        if right.beyond == Beyond::AnythingForGood {
            return right.clone();
        }
        let mut joined = left.clone();
        joined.beyond = joined.beyond.max(right.beyond);
        for part in &right.parts {
            self.add(&mut joined.parts, part);
        }
        self.widen(joined)
    }

    fn add(&self, parts: &mut Vec<Part>, part: &Part) {
        if parts.contains(part) || self.is_covered(parts, part) {
            return;
        }
        match part {
            Part::Object(object) => {
                let known = parts.iter_mut().find_map(|known| match known {
                    Part::Object(known) if known.classes == object.classes => Some(known),
                    _ => None,
                });
                match known {
                    Some(known) => *known = Arc::new(self.join_objects(known, object)),
                    None => parts.push(part.clone()),
                }
            }
            Part::Inert(classes) => {
                let known = parts.iter_mut().find_map(|known| match known {
                    Part::Inert(known) => Some(known),
                    _ => None,
                });
                match known {
                    Some(known) if classes.is_subset(known) => {}
                    Some(known) => {
                        *known = self.set_of(known.union(classes).cloned().collect());
                    }
                    None => parts.push(part.clone()),
                }
            }
            Part::Function(closure) => {
                let known = parts.iter_mut().find_map(|known| match known {
                    Part::Function(known)
                        if known.code == closure.code
                            && known.environment == closure.environment
                            && known.classes == closure.classes =>
                    {
                        Some(known)
                    }
                    _ => None,
                });
                match known {
                    Some(known) => {
                        *known = Arc::new(Closure {
                            attributes: self.join(&known.attributes, &closure.attributes),
                            ..Closure::clone(known)
                        });
                    }
                    None => parts.push(part.clone()),
                }
            }
            _ => parts.push(part.clone()),
        }
    }

    fn is_covered(&self, parts: &[Part], part: &Part) -> bool {
        let Some(classes) = parts.iter().find_map(|known| match known {
            Part::Inert(classes) => Some(classes),
            _ => None,
        }) else {
            return false;
        };
        let mut is_subset = true;
        let is_inert = self.visit_classes_of_part(part, &mut |held| {
            is_subset &= self.among_these(held).all(|class| classes.contains(class));
        });
        is_inert && is_subset
    }

    fn join_objects(&self, left: &Object, right: &Object) -> Object {
        Object {
            classes: left.classes.clone(),
            contents: self.join_contents(&left.contents, &right.contents),
            attributes: self.join(&left.attributes, &right.attributes),
        }
    }

    fn join_contents(&self, left: &Contents, right: &Contents) -> Contents {
        if let (Contents::Ordered(left), Contents::Ordered(right)) = (left, right)
            && left.len() == right.len()
            && left
                .iter()
                .zip(right)
                .all(|(left, right)| left.0 == right.0)
        {
            return Contents::Ordered(
                left.iter()
                    .zip(right)
                    .map(|(left, right)| (left.0.clone(), self.join(&left.1, &right.1)))
                    .collect(),
            );
        }
        if matches!(left, Contents::Unlisted(_)) || matches!(right, Contents::Unlisted(_)) {
            return Contents::Unlisted(
                self.join_all(left.values().into_iter().chain(right.values()).cloned()),
            );
        }
        let (left, left_rest) = self.fields(left);
        let (right, right_rest) = self.fields(right);
        let absent = Value::null();
        let fields = left
            .keys()
            .chain(right.keys())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|name| {
                let side = |fields: &BTreeMap<Atom, Value>, rest: &Value| match fields.get(name) {
                    Some(value) => value.clone(),
                    None => self.join(&absent, rest),
                };
                (
                    name.clone(),
                    self.join(&side(&left, &left_rest), &side(&right, &right_rest)),
                )
            })
            .collect();
        Contents::Mixed {
            fields,
            rest: self.join(&left_rest, &right_rest),
        }
    }

    pub(super) fn fields(&self, contents: &Contents) -> (BTreeMap<Atom, Value>, Value) {
        match contents {
            Contents::Mixed { fields, rest } => (fields.clone(), rest.clone()),
            Contents::Unlisted(held) => (BTreeMap::new(), held.clone()),
            Contents::Ordered(elements) => {
                let mut fields = BTreeMap::new();
                let mut rest = Value::impossible();
                for (name, value) in elements {
                    match name {
                        Some(name) if !fields.contains_key(name) => {
                            fields.insert(name.clone(), value.clone());
                        }
                        _ => rest = self.join(&rest, value),
                    }
                }
                (fields, rest)
            }
        }
    }

    fn widen(&self, mut value: Value) -> Value {
        if let Some(inert) = value
            .parts
            .iter()
            .find(|part| matches!(part, Part::Inert(_)))
            .cloned()
        {
            value.parts.retain(|part| {
                *part == inert || !self.is_covered(std::slice::from_ref(&inert), part)
            });
        }
        let is_simple = |part: &Part| {
            matches!(part, Part::Constant(value) if value.attributes.is_empty()
                && !matches!(value.data, ValueData::List(_) | ValueData::Null))
        };
        let has_plain = value.parts.contains(&Part::Plain);
        let simple = value.parts.iter().filter(|part| is_simple(part)).count();
        if simple > DISTINCT_CONSTANTS || (simple > 0 && has_plain) {
            value.parts.retain(|part| !is_simple(part));
            if !has_plain {
                value.parts.push(Part::Plain);
            }
        }
        if value.parts.len() > DISTINCT_PARTS
            || depth(&value) > DEEPEST_OBJECT
            || !fits(&value, &mut { LARGEST_VALUE })
        {
            return match self.inert_classes(&value) {
                Some(classes) => Part::Inert(self.set_of(classes)).into(),
                None => Value {
                    parts: Vec::new(),
                    beyond: Beyond::AnythingForGood,
                },
            };
        }
        value
    }

    pub(super) fn inert_classes(&self, value: &Value) -> Option<BTreeSet<ClassName>> {
        let mut classes = BTreeSet::new();
        self.visit_classes(value, &mut |held| {
            classes.extend(self.among_these(held).cloned());
        })
        .then_some(classes)
    }

    pub(super) fn set_of(&self, classes: BTreeSet<ClassName>) -> ClassSet {
        let set = ClassSet::from(classes);
        let mut sets = self.1.borrow_mut();
        if let Some(known) = sets.get(&set) {
            return known.clone();
        }
        sets.insert(set.clone());
        set
    }

    pub(super) fn without_details(&self, value: &Value) -> Value {
        let parts = value.parts.iter().map(|part| match part {
            Part::Constant(constant) if constant.data == ValueData::Null => part.clone().into(),
            Part::Constant(constant)
                if constant.attributes.is_empty()
                    && !matches!(constant.data, ValueData::List(_)) =>
            {
                Value::plain()
            }
            Part::Constant(_) | Part::Object(_) => match self.inert_classes(&part.clone().into()) {
                Some(classes) => Part::Inert(self.set_of(classes)).into(),
                None => part.clone().into(),
            },
            _ => part.clone().into(),
        });
        let mut joined = self.join_all(parts);
        joined.beyond = joined.beyond.max(value.beyond);
        joined
    }

    pub(super) fn is_inert(&self, value: &Value) -> bool {
        self.visit_classes(value, &mut |_| {})
    }

    pub(super) fn among_these<'a>(
        &'a self,
        held: HeldClasses<'a>,
    ) -> impl Iterator<Item = &'a ClassName> {
        let (all, some) = match held {
            HeldClasses::All(classes) => (Some(classes.iter()), None),
            HeldClasses::Of(classes) => (None, Some(self.matter(classes))),
        };
        all.into_iter().flatten().chain(some.into_iter().flatten())
    }

    pub(super) fn visit_classes(
        &self,
        value: &Value,
        visit: &mut dyn FnMut(HeldClasses<'_>),
    ) -> bool {
        !value.may_be_anything()
            && value
                .parts
                .iter()
                .all(|part| self.visit_classes_of_part(part, visit))
    }

    fn visit_classes_of_part(&self, part: &Part, visit: &mut dyn FnMut(HeldClasses<'_>)) -> bool {
        match part {
            Part::Plain | Part::RoutineAddress(_) | Part::Unfollowed => true,
            Part::Constant(value) => visit_constant_classes(value, visit),
            Part::Inert(classes) => {
                visit(HeldClasses::All(classes));
                true
            }
            Part::Object(object) => {
                visit(HeldClasses::Of(&object.classes));
                object
                    .contents
                    .values()
                    .into_iter()
                    .chain([&object.attributes])
                    .all(|value| self.visit_classes(value, visit))
            }
            Part::Code(_)
            | Part::AnyCode
            | Part::Function(_)
            | Part::Installed(..)
            | Part::Environment(_) => false,
        }
    }

    pub(super) fn is_unclassed(&self, value: &Value) -> bool {
        !value.may_be_anything()
            && value.parts.iter().all(|part| match part {
                Part::Constant(value) => value.attribute("class").is_none(),
                Part::Object(object) => object.classes.is_empty(),
                Part::Function(closure) => closure.classes.is_empty(),
                Part::Plain | Part::Code(_) | Part::AnyCode | Part::Installed(..) => true,
                Part::Inert(_)
                | Part::RoutineAddress(_)
                | Part::Environment(_)
                | Part::Unfollowed => false,
            })
    }
}

fn visit_constant_classes(value: &KnownValue, visit: &mut dyn FnMut(HeldClasses<'_>)) -> bool {
    let Some(own) = value.classes() else {
        return false;
    };
    visit(HeldClasses::Of(&own));
    let elements = match &value.data {
        ValueData::List(elements) => elements.as_slice(),
        _ => &[],
    };
    elements
        .iter()
        .chain(value.attributes.iter().map(|(_, value)| value))
        .all(|part| {
            part.known()
                .is_some_and(|value| visit_constant_classes(value, visit))
        })
}

fn fits(value: &Value, room: &mut usize) -> bool {
    value.parts.iter().all(|part| {
        if *room == 0 {
            return false;
        }
        *room -= 1;
        match part {
            Part::Object(object) => {
                object
                    .contents
                    .values()
                    .into_iter()
                    .all(|held| fits(held, room))
                    && fits(&object.attributes, room)
            }
            Part::Function(closure) => fits(&closure.attributes, room),
            _ => true,
        }
    })
}

fn depth(value: &Value) -> usize {
    value
        .parts
        .iter()
        .map(|part| match part {
            Part::Object(object) => {
                1 + object
                    .contents
                    .values()
                    .into_iter()
                    .chain([&object.attributes])
                    .map(depth)
                    .max()
                    .unwrap_or(0)
            }
            Part::Function(closure) => depth(&closure.attributes),
            _ => 0,
        })
        .max()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::super::environment::{Environments, Place};
    use super::*;
    use crate::syntax::{SourceId, Span};

    fn domain() -> DispatchClasses {
        DispatchClasses::from(BTreeSet::from([ClassName::new("a"), ClassName::new("b")]))
    }

    fn inert(classes: &[&str]) -> Value {
        let classes = classes.iter().map(|class| ClassName::new(*class));
        Part::Inert(classes.collect::<BTreeSet<_>>().into()).into()
    }

    fn function(attributes: Value, environment: EnvironmentId) -> Value {
        Part::Function(Arc::new(Closure {
            code: Arc::new(FunctionCode {
                parameters: Vec::new(),
                body: Code::Null,
                span: Span::new(SourceId(0), 0, 1),
            }),
            environment,
            label: "f".into(),
            classes: Vec::new(),
            attributes,
        }))
        .into()
    }

    fn simple_values() -> Vec<Value> {
        let mut environments = Environments::default();
        let global = environments.at(Place::Global, None);
        vec![
            Value::impossible(),
            Value::unknown(),
            Value {
                parts: Vec::new(),
                beyond: Beyond::AnythingForGood,
            },
            Value::null(),
            Value::logical(true),
            Value::either(),
            Value::strings((0..3).map(|n| n.to_string().into())),
            Value::plain(),
            Value::unfollowed(),
            inert(&[]),
            inert(&["a"]),
            inert(&["a", "b"]),
            Part::Code(Code::Null).into(),
            Part::AnyCode.into(),
            Part::Installed(Owner::Base, "c".into()).into(),
            global.into(),
            function(Value::impossible(), global),
            function(Value::logical(true), global),
        ]
    }

    fn values_holding(held: &[Value]) -> Vec<Value> {
        let class = |class: &str| vec![ClassName::new(class)];
        let mut values = Vec::new();
        for (at, one) in held.iter().enumerate() {
            let other = &held[(at * 7 + 3) % held.len()];
            let element = |name: Option<&str>, value: &Value| (name.map(Atom::from), value.clone());
            let contents = match at % 5 {
                0 => Contents::Ordered(vec![element(Some("x"), one)]),
                1 => Contents::Ordered(vec![element(Some("x"), one), element(Some("x"), other)]),
                2 => Contents::Ordered(vec![element(None, one), element(Some("y"), other)]),
                3 => Contents::Mixed {
                    fields: BTreeMap::from([("y".into(), one.clone())]),
                    rest: other.clone(),
                },
                _ => Contents::Unlisted(one.clone()),
            };
            let classes = match at % 3 {
                0 => Vec::new(),
                1 => class("a"),
                _ => class("unused"),
            };
            values.push(
                Object {
                    classes: classes.clone(),
                    contents,
                    attributes: if at % 4 == 0 {
                        other.clone()
                    } else {
                        Value::impossible()
                    },
                }
                .into(),
            );
        }
        values
    }

    fn assert_absorbs(domain: &DispatchClasses, joined: &Value, part: &Value) {
        let again = domain.join(joined, part);
        assert!(
            again == *joined,
            "joining\n{part:?}\ninto\n{joined:?}\nagain gave\n{again:?}"
        );
    }

    #[test]
    fn a_join_absorbs_everything_joined_before() {
        let domain = domain();
        let mut values = simple_values();
        let held = values_holding(&values);
        let deeper = values_holding(&held);
        values.extend(held);
        values.extend(deeper.into_iter().step_by(2));
        for one in &values {
            for other in &values {
                let both = domain.join(one, other);
                assert_absorbs(&domain, &both, one);
                assert_absorbs(&domain, &both, other);
                for third in &values {
                    let all = domain.join(&both, third);
                    assert_absorbs(&domain, &all, one);
                    assert_absorbs(&domain, &all, other);
                    assert_absorbs(&domain, &all, third);
                }
            }
        }
    }

    #[test]
    fn joining_ever_more_values_reaches_an_end() {
        let domain = domain();
        let simple = simple_values();
        let mut joined = Value::impossible();
        let mut changes = 0;
        for round in 0..400 {
            let constant = Value::string(round.to_string());
            let deep = values_holding(&[simple[round % simple.len()].clone(), constant.clone()]);
            for value in
                deep.into_iter()
                    .chain([constant])
                    .chain([Object::list(Contents::Ordered(vec![(
                        Some(round.to_string().into()),
                        joined.clone(),
                    )]))
                    .into()])
            {
                let more = domain.join(&joined, &value);
                assert_absorbs(&domain, &more, &value);
                assert_absorbs(&domain, &more, &joined);
                changes += usize::from(more != joined);
                joined = more;
            }
        }
        assert!(changes < 200, "{changes} changes");
    }
}
