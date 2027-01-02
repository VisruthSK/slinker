use crate::package::{Atom, ClassName, EnvironmentLabel, MemberPath};
use crate::target_env::TargetEnvironment;
use serde::{Deserialize, Serialize};

pub const STORED_VALUE_PARTS: usize = 256;
pub const STORED_STRING_BYTES: usize = 4096;

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StoredValue {
    Known(KnownValue),
    Opaque { classes: Option<Vec<ClassName>> },
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct KnownValue {
    pub data: ValueData,
    pub attributes: Vec<(Atom, StoredValue)>,
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValueData {
    Null,
    Logical(Vec<Option<bool>>),
    Integer(Vec<Option<i32>>),
    Double(Vec<DoubleBits>),
    Character(Vec<Option<Atom>>),
    UnsentVector,
    Symbol(Atom),
    Code(Atom),
    List(Vec<StoredValue>),
    Function(MemberPath),
    Primitive(Atom),
    Environment(EnvironmentLabel),
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DoubleBits(u64);

impl DoubleBits {
    const MISSING: Self = Self(0x7FF0_0000_0000_07A2);

    pub fn missing() -> Self {
        Self::MISSING
    }

    pub fn is_missing(self) -> bool {
        self.0 & 0xFFFF_FFFF == 1954 && self.value().is_nan()
    }

    pub fn value(self) -> f64 {
        f64::from_bits(self.0)
    }
}

impl From<f64> for DoubleBits {
    fn from(value: f64) -> Self {
        Self(value.to_bits())
    }
}

impl StoredValue {
    pub fn unknown() -> Self {
        Self::Opaque { classes: None }
    }

    pub fn known(&self) -> Option<&KnownValue> {
        match self {
            Self::Known(value) => Some(value),
            Self::Opaque { .. } => None,
        }
    }
}

impl KnownValue {
    pub fn plain(data: ValueData) -> Self {
        Self {
            data,
            attributes: Vec::new(),
        }
    }

    pub fn null() -> Self {
        Self::plain(ValueData::Null)
    }

    pub fn logical(value: bool) -> Self {
        Self::plain(ValueData::Logical(vec![Some(value)]))
    }

    pub fn string(value: impl Into<Atom>) -> Self {
        Self::plain(ValueData::Character(vec![Some(value.into())]))
    }

    pub fn attribute(&self, name: &str) -> Option<&StoredValue> {
        self.attributes
            .iter()
            .find(|(attribute, _)| attribute == name)
            .map(|(_, value)| value)
    }

    pub fn classes(&self) -> Option<Vec<ClassName>> {
        match self.attribute("class") {
            None => Some(Vec::new()),
            Some(StoredValue::Known(KnownValue {
                data: ValueData::Character(classes),
                ..
            })) => classes
                .iter()
                .map(|class| Some(class.as_ref()?.as_str().into()))
                .collect(),
            Some(_) => None,
        }
    }

    pub fn single_string(&self) -> Option<&Atom> {
        match &self.data {
            ValueData::Character(strings) => match strings.as_slice() {
                [Some(string)] => Some(string),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn sent_length(&self) -> usize {
        match &self.data {
            ValueData::Null => 0,
            ValueData::Logical(values) => values.len(),
            ValueData::Integer(values) => values.len(),
            ValueData::Double(values) => values.len(),
            ValueData::Character(values) => values.len(),
            ValueData::List(values) => values.len(),
            ValueData::UnsentVector
            | ValueData::Symbol(_)
            | ValueData::Code(_)
            | ValueData::Function(_)
            | ValueData::Primitive(_)
            | ValueData::Environment(_) => 1,
        }
    }

    fn is_data_of_base_classes(&self) -> bool {
        let data = match &self.data {
            ValueData::Null
            | ValueData::Logical(_)
            | ValueData::Integer(_)
            | ValueData::Double(_)
            | ValueData::Character(_) => true,
            ValueData::List(values) => values.iter().all(is_data_of_base_classes),
            ValueData::UnsentVector
            | ValueData::Symbol(_)
            | ValueData::Code(_)
            | ValueData::Function(_)
            | ValueData::Primitive(_)
            | ValueData::Environment(_) => false,
        };
        data && self.classes().is_some_and(|classes| {
            classes
                .iter()
                .all(|class| BASE_DATA_CLASSES.contains(&class.as_str()))
        }) && self
            .attributes
            .iter()
            .all(|(_, value)| is_data_of_base_classes(value))
    }

    fn every_string(&self, accepts: impl Fn(&str) -> bool + Copy) -> bool {
        fn stored(value: &StoredValue, accepts: impl Fn(&str) -> bool + Copy) -> bool {
            value
                .known()
                .is_some_and(|value| value.every_string(accepts))
        }
        let data = match &self.data {
            ValueData::Character(strings) => strings.iter().flatten().all(|text| accepts(text)),
            ValueData::List(values) => values.iter().all(|value| stored(value, accepts)),
            _ => true,
        };
        data && self
            .attributes
            .iter()
            .all(|(_, value)| stored(value, accepts))
    }

    fn holds(&self, kind: impl Fn(&ValueData) -> bool + Copy) -> bool {
        kind(&self.data)
            || matches!(&self.data, ValueData::List(values) if values.iter().any(|value| {
                value.known().is_none_or(|value| value.holds(kind))
            }))
    }
}

const BASE_DATA_CLASSES: [&str; 6] = [
    "data.frame",
    "factor",
    "numeric_version",
    "package_version",
    "R_system_version",
    "simple.list",
];

fn is_data_of_base_classes(value: &StoredValue) -> bool {
    value
        .known()
        .is_some_and(KnownValue::is_data_of_base_classes)
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BaseFunctionKind {
    Primitive,
    Internal,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Needs {
    AsciiText,
    NoText,
    NoDoubles,
    NoDoublesWithText,
    FixedPattern { pattern: usize, fixed: usize },
}

pub const PRIMITIVES_SETTLED_BY_HAND: &[&str] = &[
    "$",
    "$<-",
    "[",
    "[<-",
    "[[",
    "[[<-",
    "as.character",
    "as.double",
    "as.integer",
    "as.logical",
    "attr",
    "attr<-",
    "attributes",
    "attributes<-",
    "class",
    "class<-",
    "dim",
    "dim<-",
    "is.array",
    "is.character",
    "is.double",
    "is.integer",
    "is.list",
    "is.logical",
    "is.matrix",
    "is.na",
    "is.null",
    "is.numeric",
    "is.object",
    "length",
    "list",
    "names",
    "names<-",
    "nzchar",
    "oldClass",
    "oldClass<-",
    "startsWith",
    "endsWith",
    "unclass",
    "any",
    "all",
];

pub const INTERNALS_SETTLED_BY_HAND: &[&str] = &[
    "as.vector",
    "duplicated",
    "grepl",
    "gsub",
    "identical",
    "inherits",
    "is.vector",
    "match",
    "nchar",
    "paste",
    "paste0",
    "rep_len",
    "strsplit",
    "sub",
    "substr",
    "typeof",
    "unique",
    "unlist",
    "which",
];

fn needs(kind: BaseFunctionKind, name: &str) -> Needs {
    use BaseFunctionKind::{Internal, Primitive};
    match (kind, name) {
        (Internal, "grepl" | "sub" | "gsub") => Needs::FixedPattern {
            pattern: 0,
            fixed: 5,
        },
        (Internal, "strsplit") => Needs::FixedPattern {
            pattern: 1,
            fixed: 2,
        },
        (Primitive, "as.character" | "nzchar")
        | (Internal, "paste" | "paste0" | "nchar" | "substr") => Needs::NoDoubles,
        (Primitive, "as.double" | "as.integer") => Needs::NoText,
        (Primitive, "==" | "!=" | "c")
        | (Internal, "as.vector" | "duplicated" | "match" | "unique" | "unlist") => {
            Needs::NoDoublesWithText
        }
        (Primitive, "rep" | "seq_along" | "(") => Needs::AsciiText,
        (Primitive, name) if PRIMITIVES_SETTLED_BY_HAND.contains(&name) => Needs::AsciiText,
        (Internal, _) => Needs::AsciiText,
        (Primitive, _) => Needs::NoText,
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct ConstantCall {
    kind: BaseFunctionKind,
    function: Atom,
    arguments: Vec<ConstantArgument>,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct ConstantArgument {
    pub name: Option<Atom>,
    pub value: Option<KnownValue>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Evaluation {
    Value(StoredValue),
    Warns,
    Fails,
}

impl ConstantCall {
    pub fn new(
        target: &TargetEnvironment,
        kind: BaseFunctionKind,
        function: &str,
        arguments: Vec<ConstantArgument>,
    ) -> Option<Self> {
        if !is_settled(target, kind, function) {
            return None;
        }
        let values = || {
            arguments
                .iter()
                .filter_map(|argument| argument.value.as_ref())
        };
        let has_text =
            || values().any(|value| value.holds(|data| matches!(data, ValueData::Character(_))));
        let has_doubles =
            || values().any(|value| value.holds(|data| matches!(data, ValueData::Double(_))));
        let gives_the_same_everywhere = match needs(kind, function) {
            Needs::AsciiText => true,
            Needs::NoText => !has_text(),
            Needs::NoDoubles => !has_doubles(),
            Needs::NoDoublesWithText => !(has_doubles() && has_text()),
            Needs::FixedPattern { pattern, fixed } => {
                !has_doubles() && has_fixed_pattern(&arguments, pattern, fixed)
            }
        };
        (gives_the_same_everywhere
            && values()
                .all(|value| value.every_string(str::is_ascii) && value.is_data_of_base_classes()))
        .then(|| Self {
            kind,
            function: function.into(),
            arguments,
        })
    }

    pub fn kind(&self) -> BaseFunctionKind {
        self.kind
    }

    pub fn function(&self) -> &str {
        &self.function
    }

    pub fn arguments(&self) -> &[ConstantArgument] {
        &self.arguments
    }
}

pub fn is_settled(target: &TargetEnvironment, kind: BaseFunctionKind, function: &str) -> bool {
    match kind {
        BaseFunctionKind::Primitive => {
            PRIMITIVES_SETTLED_BY_HAND.contains(&function)
                || target.folded_by_the_compiler.contains(function)
        }
        BaseFunctionKind::Internal => INTERNALS_SETTLED_BY_HAND.contains(&function),
    }
}

fn has_fixed_pattern(arguments: &[ConstantArgument], pattern: usize, fixed: usize) -> bool {
    let is_true = |argument: &ConstantArgument| {
        argument.value.as_ref().is_some_and(
            |value| matches!(&value.data, ValueData::Logical(values) if values != &[Some(false)]),
        )
    };
    let is_plain_text = arguments.get(fixed).is_some_and(is_true);
    let other_flags = arguments
        .iter()
        .enumerate()
        .any(|(position, argument)| position != fixed && is_true(argument));
    !other_flags
        && (is_plain_text
            || arguments
                .get(pattern)
                .and_then(|argument| argument.value.as_ref())
                .and_then(KnownValue::single_string)
                .is_some_and(|pattern| matches_the_same_in_every_locale(pattern)))
}

fn matches_the_same_in_every_locale(pattern: &str) -> bool {
    let mut in_brackets = false;
    let mut characters = pattern.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '\\' if in_brackets => return false,
            '\\' => match characters.next() {
                Some(escaped) if escaped.is_ascii_punctuation() && !"<>".contains(escaped) => {}
                _ => return false,
            },
            '[' if in_brackets => return false,
            '[' => {
                in_brackets = true;
                if characters.peek() == Some(&'^') {
                    characters.next();
                }
                if characters.peek() == Some(&']') {
                    return false;
                }
            }
            '-' if in_brackets => return false,
            ']' => in_brackets = false,
            _ => {}
        }
    }
    !in_brackets
}
