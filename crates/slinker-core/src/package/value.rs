use crate::package::{Atom, ClassName, EnvironmentLabel, MemberPath};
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

const BASE_DATA_CLASSES: [&str; 5] = [
    "data.frame",
    "factor",
    "numeric_version",
    "package_version",
    "R_system_version",
];

fn is_data_of_base_classes(value: &StoredValue) -> bool {
    value
        .known()
        .is_some_and(KnownValue::is_data_of_base_classes)
}

macro_rules! pure_base_functions {
    ($($variant:ident = $name:literal => $needs:ident,)*) => {
        #[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
        pub enum PureBaseFunction {
            $(#[serde(rename = $name)] $variant,)*
        }

        impl PureBaseFunction {
            pub fn named(name: &str) -> Option<Self> {
                match name {
                    $($name => Some(Self::$variant),)*
                    _ => None,
                }
            }

            pub fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)*
                }
            }

            fn needs(self) -> Needs {
                match self {
                    $(Self::$variant => Needs::$needs,)*
                }
            }
        }
    };
}

#[derive(Clone, Copy)]
enum Needs {
    Data,
    NoStrings,
    NoDoubles,
    NoNumbersAmongText,
    AsciiText,
    FixedPattern,
}

pure_base_functions! {
    Subset = "[" => Data,
    Element = "[[" => Data,
    Member = "$" => Data,
    ReplaceSubset = "[<-" => Data,
    ReplaceElement = "[[<-" => Data,
    ReplaceMember = "$<-" => Data,
    Attribute = "attr" => Data,
    ReplaceAttribute = "attr<-" => Data,
    Attributes = "attributes" => Data,
    ReplaceAttributes = "attributes<-" => Data,
    Names = "names" => Data,
    ReplaceNames = "names<-" => Data,
    Dimensions = "dim" => Data,
    ReplaceDimensions = "dim<-" => Data,
    Class = "class" => Data,
    OldClass = "oldClass" => Data,
    ReplaceClass = "class<-" => Data,
    ReplaceOldClass = "oldClass<-" => Data,
    Unclass = "unclass" => Data,
    Inherits = "inherits" => Data,
    Structure = "structure" => Data,
    CompactRowNames = ".set_row_names" => Data,
    Rows = "nrow" => Data,
    Columns = "ncol" => Data,
    Length = "length" => Data,
    IndicesAlong = "seq_along" => Data,
    IndicesTo = "seq_len" => Data,
    Repeat = "rep" => Data,
    RepeatToLength = "rep_len" => Data,
    RepeatTimes = "rep.int" => Data,
    Reverse = "rev" => Data,
    Combine = "c" => NoNumbersAmongText,
    List = "list" => Data,
    AsList = "as.list" => Data,
    Unlist = "unlist" => NoNumbersAmongText,
    AsVector = "as.vector" => NoNumbersAmongText,
    AsCharacter = "as.character" => NoDoubles,
    AsInteger = "as.integer" => NoStrings,
    AsDouble = "as.double" => NoStrings,
    AsNumeric = "as.numeric" => NoStrings,
    AsLogical = "as.logical" => Data,
    Equal = "==" => NoNumbersAmongText,
    NotEqual = "!=" => NoNumbersAmongText,
    Less = "<" => NoStrings,
    LessOrEqual = "<=" => NoStrings,
    Greater = ">" => NoStrings,
    GreaterOrEqual = ">=" => NoStrings,
    Not = "!" => Data,
    And = "&" => Data,
    Or = "|" => Data,
    ExclusiveOr = "xor" => Data,
    Any = "any" => Data,
    All = "all" => Data,
    Add = "+" => NoStrings,
    Subtract = "-" => NoStrings,
    Multiply = "*" => NoStrings,
    Largest = "max" => NoStrings,
    Smallest = "min" => NoStrings,
    Sum = "sum" => NoStrings,
    Which = "which" => Data,
    Match = "match" => NoNumbersAmongText,
    IsIn = "%in%" => NoNumbersAmongText,
    Unique = "unique" => NoNumbersAmongText,
    SetDifference = "setdiff" => NoNumbersAmongText,
    IsMissing = "is.na" => Data,
    IsNull = "is.null" => Data,
    IsCharacter = "is.character" => Data,
    IsLogical = "is.logical" => Data,
    IsNumeric = "is.numeric" => Data,
    IsInteger = "is.integer" => Data,
    IsDouble = "is.double" => Data,
    IsList = "is.list" => Data,
    IsAtomic = "is.atomic" => Data,
    IsVector = "is.vector" => Data,
    IsObject = "is.object" => Data,
    IsFunction = "is.function" => Data,
    IsEnvironment = "is.environment" => Data,
    IsDataFrame = "is.data.frame" => Data,
    TypeOf = "typeof" => Data,
    Identical = "identical" => Data,
    IsTrue = "isTRUE" => Data,
    IsFalse = "isFALSE" => Data,
    IsNotEmpty = "nzchar" => NoDoubles,
    Paste = "paste" => NoDoubles,
    PasteClosely = "paste0" => NoDoubles,
    StartsWith = "startsWith" => AsciiText,
    EndsWith = "endsWith" => AsciiText,
    Characters = "nchar" => AsciiText,
    Substring = "substr" => AsciiText,
    Substrings = "substring" => AsciiText,
    Matches = "grepl" => FixedPattern,
    ReplaceFirst = "sub" => FixedPattern,
    ReplaceEvery = "gsub" => FixedPattern,
    SplitText = "strsplit" => FixedPattern,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct ConstantCall {
    function: PureBaseFunction,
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
    pub fn new(function: PureBaseFunction, arguments: Vec<ConstantArgument>) -> Option<Self> {
        let values = || {
            arguments
                .iter()
                .filter_map(|argument| argument.value.as_ref())
        };
        let ascii = || values().all(|value| value.every_string(|text| text.is_ascii()));
        let has_strings =
            || values().any(|value| value.holds(|data| matches!(data, ValueData::Character(_))));
        let has_doubles =
            || values().any(|value| value.holds(|data| matches!(data, ValueData::Double(_))));
        let gives_the_same_everywhere = match function.needs() {
            Needs::Data => ascii(),
            Needs::NoStrings => !has_strings(),
            Needs::NoDoubles => ascii() && !has_doubles(),
            Needs::NoNumbersAmongText => ascii() && !(has_doubles() && has_strings()),
            Needs::AsciiText => ascii(),
            Needs::FixedPattern => {
                ascii() && !has_doubles() && has_fixed_pattern(function, &arguments)
            }
        };
        (gives_the_same_everywhere && values().all(KnownValue::is_data_of_base_classes)).then_some(
            Self {
                function,
                arguments,
            },
        )
    }

    pub fn function(&self) -> PureBaseFunction {
        self.function
    }

    pub fn arguments(&self) -> &[ConstantArgument] {
        &self.arguments
    }
}

fn has_fixed_pattern(function: PureBaseFunction, arguments: &[ConstantArgument]) -> bool {
    let position = usize::from(function == PureBaseFunction::SplitText);
    arguments.iter().all(|argument| argument.name.is_none())
        && arguments
            .get(position)
            .and_then(|argument| argument.value.as_ref())
            .and_then(KnownValue::single_string)
            .is_some_and(|pattern| matches_the_same_in_every_locale(pattern))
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
