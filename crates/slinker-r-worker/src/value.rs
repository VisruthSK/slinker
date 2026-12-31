use super::InspectionResult;
use harp::RFunctionExt;
use harp::object::RObject;
use slinker_core::package::{
    Atom, BaseFunctionKind, ClassName, ConstantCall, DoubleBits, EnvironmentLabel, Evaluation,
    KnownValue, MemberPath, MemberStep, STORED_STRING_BYTES, STORED_VALUE_PARTS, StoredValue,
    ValueData,
};

const SOURCE_REFERENCES: [&str; 3] = ["srcref", "srcfile", "wholeSrcref"];
const DEEPEST_PART: usize = 32;

pub(super) type LabelOf<'a> =
    &'a mut dyn FnMut(libr::SEXP) -> InspectionResult<Option<EnvironmentLabel>>;

pub(super) struct ValueReader<'a> {
    label_of: LabelOf<'a>,
    remaining: usize,
}

impl<'a> ValueReader<'a> {
    pub(super) fn new(label_of: LabelOf<'a>) -> Self {
        Self {
            label_of,
            remaining: STORED_VALUE_PARTS,
        }
    }

    pub(super) fn read(&mut self, value: libr::SEXP) -> InspectionResult<StoredValue> {
        self.read_part(value, &MemberPath::root(), 0)
    }

    fn read_part(
        &mut self,
        value: libr::SEXP,
        path: &MemberPath,
        depth: usize,
    ) -> InspectionResult<StoredValue> {
        if RObject::view(value).is_s4() {
            return Ok(StoredValue::unknown());
        }
        let data = if depth > DEEPEST_PART {
            None
        } else {
            self.read_data(value, path, depth)?
        };
        let Some(data) = data else {
            return Ok(StoredValue::Opaque {
                classes: classes_of(value),
            });
        };
        let mut attributes = pairlist_names(value)?;
        for (step, attribute) in super::walk::children(value)? {
            let MemberStep::Attribute { name, .. } = &step else {
                continue;
            };
            if SOURCE_REFERENCES.contains(&name.as_str()) {
                continue;
            }
            let name = Atom::from(name.as_str());
            attributes.push((
                name,
                self.read_part(attribute, &path.child(step), depth + 1)?,
            ));
        }
        Ok(StoredValue::Known(KnownValue { data, attributes }))
    }

    fn spend(&mut self, parts: usize) -> bool {
        let affordable = parts <= self.remaining;
        if affordable {
            self.remaining -= parts;
        }
        affordable
    }

    fn read_data(
        &mut self,
        value: libr::SEXP,
        path: &MemberPath,
        depth: usize,
    ) -> InspectionResult<Option<ValueData>> {
        let kind = harp::utils::r_typeof(value);
        let is_foreign_altrep = harp::utils::r_is_altrep(value)
            && !harp::utils::r_altrep_class(value).starts_with("base::");
        if harp::utils::r_is_altrep(value) && kind == libr::VECSXP {
            return Ok(None);
        }
        Ok(match kind {
            libr::NILSXP => Some(ValueData::Null),
            libr::LGLSXP | libr::INTSXP | libr::REALSXP | libr::STRSXP => {
                let is_sendable = !is_foreign_altrep
                    && usize::try_from(harp::object::r_length(value))
                        .is_ok_and(|length| self.spend(length))
                    && (kind != libr::STRSXP || is_ascii(value)?);
                Some(
                    is_sendable
                        .then(|| read_vector(value, kind))
                        .flatten()
                        .unwrap_or(ValueData::UnsentVector),
                )
            }
            libr::CPLXSXP | libr::RAWSXP => Some(ValueData::UnsentVector),
            libr::VECSXP | libr::LISTSXP => {
                let elements = super::walk::children(value)?
                    .into_iter()
                    .filter(|(step, _)| matches!(step, MemberStep::Element(_)))
                    .collect::<Vec<_>>();
                if !self.spend(elements.len()) {
                    return Ok(None);
                }
                Some(ValueData::List(
                    elements
                        .into_iter()
                        .map(|(step, element)| {
                            self.read_part(element, &path.child(step), depth + 1)
                        })
                        .collect::<InspectionResult<_>>()?,
                ))
            }
            libr::SYMSXP => {
                let name = String::from(harp::symbol::RSymbol::new(value)?);
                (!name.is_empty()).then(|| ValueData::Symbol(name.into()))
            }
            libr::LANGSXP => read_code(value)?.map(ValueData::Code),
            libr::CLOSXP => Some(ValueData::Function(path.clone())),
            libr::BUILTINSXP | libr::SPECIALSXP => {
                let name = harp::RFunction::new("", ".slinker_primitive_name")
                    .add(RObject::view(value))
                    .call()
                    .and_then(String::try_from)?;
                Some(ValueData::Primitive(name.into()))
            }
            libr::ENVSXP => (self.label_of)(value)?
                .filter(|label| !label.is_unsupported())
                .map(ValueData::Environment),
            _ => None,
        })
    }
}

fn pairlist_names(value: libr::SEXP) -> InspectionResult<Vec<(Atom, StoredValue)>> {
    if harp::utils::r_typeof(value) != libr::LISTSXP {
        return Ok(Vec::new());
    }
    let mut names = Vec::new();
    let mut node = value;
    while harp::utils::r_typeof(node) == libr::LISTSXP {
        let tag = harp::object::r_node_tag(node);
        names.push(Some(if harp::utils::r_typeof(tag) == libr::SYMSXP {
            Atom::from(String::from(harp::symbol::RSymbol::new(tag)?))
        } else {
            Atom::from("")
        }));
        node = harp::object::r_node_cdr(node);
    }
    Ok(vec![(
        "names".into(),
        StoredValue::Known(KnownValue::plain(ValueData::Character(names))),
    )])
}

fn is_ascii(strings: libr::SEXP) -> InspectionResult<bool> {
    Ok(harp::RFunction::new("", ".slinker_is_ascii")
        .add(RObject::view(strings))
        .call()
        .and_then(bool::try_from)?)
}

fn read_vector(value: libr::SEXP, kind: libr::SEXPTYPE) -> Option<ValueData> {
    let indices = 0..harp::object::r_length(value);
    Some(match kind {
        libr::LGLSXP => ValueData::Logical(
            indices
                .map(|index| harp::object::r_lgl_get(value, index))
                .map(|element| (element != harp::object::r_lgl_na()).then_some(element != 0))
                .collect(),
        ),
        libr::INTSXP => ValueData::Integer(
            indices
                .map(|index| harp::object::r_int_get(value, index))
                .map(|element| (element != harp::object::r_int_na()).then_some(element))
                .collect(),
        ),
        libr::REALSXP => ValueData::Double(
            indices
                .map(|index| harp::object::r_dbl_get(value, index).into())
                .collect(),
        ),
        libr::STRSXP => ValueData::Character(
            indices
                .map(|index| {
                    let element = harp::object::r_chr_get(value, index);
                    if element == harp::object::r_str_na() {
                        return Some(None);
                    }
                    let text = harp::utils::r_str_to_owned_utf8(element).ok()?;
                    (text.len() <= STORED_STRING_BYTES).then(|| Some(Atom::from(text)))
                })
                .collect::<Option<_>>()?,
        ),
        _ => return None,
    })
}

fn read_code(code: libr::SEXP) -> InspectionResult<Option<Atom>> {
    let text = harp::RFunction::new("", ".slinker_exact_code")
        .add(quoted(code)?)
        .call()?;
    if harp::utils::r_typeof(text.sexp) == libr::NILSXP {
        return Ok(None);
    }
    Ok(Some(String::try_from(text)?)
        .filter(|text| text.len() <= STORED_STRING_BYTES)
        .map(Atom::from))
}

fn quoted(code: libr::SEXP) -> InspectionResult<RObject> {
    Ok(harp::call::RCall::new(harp::parse_eval_base("quote")?)
        .add(RObject::view(code))
        .build())
}

fn classes_of(value: libr::SEXP) -> Option<Vec<ClassName>> {
    let classes = RObject::view(value).class().ok()?.unwrap_or_default();
    Some(classes.into_iter().map(ClassName::from).collect())
}

pub(super) fn evaluate(call: &ConstantCall) -> InspectionResult<Evaluation> {
    let mut arguments = Vec::new();
    let mut names = Vec::new();
    let mut missing = Vec::new();
    for argument in call.arguments() {
        names.push(
            argument
                .name
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default(),
        );
        missing.push(argument.value.is_none());
        arguments.push(
            argument
                .value
                .as_ref()
                .map_or_else(|| Ok(RObject::null()), build)?,
        );
    }
    let outcome = harp::RFunction::new("", ".slinker_evaluate")
        .add(call.function())
        .add(call.kind() == BaseFunctionKind::Internal)
        .add(RObject::try_from(arguments)?)
        .add(names)
        .add(RObject::try_from(&missing)?)
        .call()?;
    if harp::utils::r_typeof(outcome.sexp) != libr::VECSXP {
        return Ok(match String::try_from(outcome)?.as_str() {
            "warning" => Evaluation::Warns,
            _ => Evaluation::Fails,
        });
    }
    let mut no_label = |_| Ok(None);
    let value = ValueReader::new(&mut no_label).read(harp::object::list_get(outcome.sexp, 0))?;
    Ok(Evaluation::Value(value))
}

fn build(value: &KnownValue) -> InspectionResult<RObject> {
    let length = isize::try_from(value.sent_length()).map_err(|_| "constant is too long")?;
    let object = match &value.data {
        ValueData::Null => RObject::null(),
        ValueData::Logical(elements) => {
            let object = RObject::from(harp::object::r_alloc_logical(length));
            for (index, element) in (0..).zip(elements) {
                harp::object::r_lgl_poke(
                    object.sexp,
                    index,
                    element.map_or_else(harp::object::r_lgl_na, i32::from),
                );
            }
            object
        }
        ValueData::Integer(elements) => {
            let object = RObject::from(harp::object::r_alloc_integer(length));
            for (index, element) in (0..).zip(elements) {
                harp::object::r_int_poke(
                    object.sexp,
                    index,
                    element.unwrap_or_else(harp::object::r_int_na),
                );
            }
            object
        }
        ValueData::Double(elements) => {
            let object = RObject::from(harp::object::r_alloc_double(length));
            for (index, element) in (0..).zip(elements) {
                harp::object::r_dbl_poke(object.sexp, index, build_double(*element));
            }
            object
        }
        ValueData::Character(elements) => {
            let texts = elements
                .iter()
                .map(|element| {
                    element
                        .as_ref()
                        .map(ToString::to_string)
                        .unwrap_or_default()
                })
                .collect::<Vec<_>>();
            let object = RObject::from(texts);
            for (index, element) in (0..).zip(elements) {
                if element.is_none() {
                    harp::object::r_chr_poke(object.sexp, index, harp::object::r_str_na());
                }
            }
            object
        }
        ValueData::List(elements) => {
            let elements = elements
                .iter()
                .map(build_stored)
                .collect::<InspectionResult<Vec<_>>>()?;
            RObject::try_from(elements)?
        }
        ValueData::UnsentVector
        | ValueData::Symbol(_)
        | ValueData::Code(_)
        | ValueData::Function(_)
        | ValueData::Primitive(_)
        | ValueData::Environment(_) => {
            return Err("only plain data can be an argument of a constant call".into());
        }
    };
    for (name, attribute) in &value.attributes {
        let symbol = harp::symbol::RSymbol::from(name.as_str());
        let attribute = build_stored(attribute)?;
        harp::try_catch(|| harp::r::attrib_poke(object.sexp, symbol.sexp, attribute.sexp))?;
    }
    Ok(object)
}

fn build_double(bits: DoubleBits) -> f64 {
    if bits.is_missing() {
        harp::object::r_dbl_na()
    } else {
        bits.value()
    }
}

fn build_stored(value: &StoredValue) -> InspectionResult<RObject> {
    value
        .known()
        .ok_or_else(|| "a constant call has an unknown part".into())
        .and_then(build)
}
