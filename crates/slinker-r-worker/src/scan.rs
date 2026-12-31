use super::runtime::DelayedBinding;
use super::value::ValueReader;
use super::{InspectionError, InspectionResult};
use harp::RFunctionExt;
use harp::environment_iter::BindingValue;
use harp::object::RObject;
use slinker_core::package::{
    BindingImage, BindingName, BindingOrigin, BindingRepresentation, ClassName, ClosureSource,
    EmbeddedClosureSource, EmbeddedEnvironmentRef, EnvironmentLabel, HeldClasses, MemberPath,
    MemberStep, ObjectImage, ObjectIssue, ObjectIssueKind, ObjectKind, PrivateBindingImage,
    PrivateEnvironmentImage, StoredValue, UnsupportedObject,
};
use slinker_core::worker::protocol::{NormalizedSource, WorkerNormalization};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::num::NonZeroUsize;

const MAX_DEPTH: usize = 128;

pub(super) fn passive_dataset(value: libr::SEXP) -> InspectionResult<Vec<ObjectIssue>> {
    let mut pending = vec![(MemberPath::root(), value, 0)];
    let mut visited = HashSet::new();
    let mut issues = Vec::new();
    while let Some((path, value, depth)) = pending.pop() {
        if depth > MAX_DEPTH {
            issues.push(member_issue(
                &path,
                ObjectIssueKind::ObjectDepth,
                "object graph exceeds 128 levels",
            ));
            continue;
        }
        if !visited.insert(value) {
            continue;
        }
        let kind = object_kind(value);
        if !matches!(
            kind,
            ObjectKind::Null
                | ObjectKind::Logical
                | ObjectKind::Integer
                | ObjectKind::Double
                | ObjectKind::Complex
                | ObjectKind::Character
                | ObjectKind::Raw
                | ObjectKind::List
                | ObjectKind::Pairlist
        ) {
            issues.push(member_issue(
                &path,
                ObjectIssueKind::NonData,
                &format!("dataset contains {kind:?}"),
            ));
            continue;
        }
        if harp::utils::r_is_altrep(value) {
            issues.extend(altrep_issues(&path, &harp::utils::r_altrep_class(value)));
        }
        pending.extend(
            super::walk::children(value)?
                .into_iter()
                .map(|(step, child)| (path.child(step), child, depth + 1)),
        );
    }
    Ok(issues)
}

fn normalize_syntax(source: &str) -> InspectionResult<String> {
    harp::RFunction::new("", ".slinker_normalize_source")
        .add(source)
        .call()
        .and_then(String::try_from)
        .map_err(InspectionError::from)
}

pub(super) fn canonical_syntax(original: &str) -> InspectionResult<NormalizedSource> {
    let source = normalize_syntax(original)?;
    let stable = source == original || normalize_syntax(&source)? == source;
    Ok(NormalizedSource { source, stable })
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Reparsed {
    Exact,
    SameCode,
    LosesHeldData,
    Different,
}

struct ReparsedClosure {
    defaults: Reparsed,
    body: Reparsed,
}

impl ReparsedClosure {
    const UNREADABLE: Self = Self {
        defaults: Reparsed::Different,
        body: Reparsed::Different,
    };

    fn of(closure: libr::SEXP, source: &str) -> InspectionResult<Self> {
        let Ok(assignment) = harp::parse_expr(source) else {
            return Ok(Self::UNREADABLE);
        };
        let Some((formals, body)) = function_parts(assignment.sexp) else {
            return Ok(Self::UNREADABLE);
        };
        Ok(Self {
            defaults: Reparsed::of(harp::r::fn_formals(closure), formals)?,
            body: Reparsed::of(
                harp::utils::r_bytecode_expr(harp::r::fn_body(closure)),
                body,
            )?,
        })
    }

    fn is_exact(&self) -> bool {
        self.defaults == Reparsed::Exact && self.body == Reparsed::Exact
    }

    fn source_alters_closure(&self) -> bool {
        self.defaults.max(self.body) > Reparsed::SameCode
    }
}

impl Reparsed {
    fn of(installed: libr::SEXP, reparsed: libr::SEXP) -> InspectionResult<Self> {
        if harp::object::is_identical(installed, reparsed) {
            return Ok(Self::Exact);
        }
        let kind = harp::utils::r_typeof(installed);
        if !matches!(kind, libr::LANGSXP | libr::LISTSXP) {
            return Ok(if is_plain_data(installed)? {
                Self::LosesHeldData
            } else {
                Self::Different
            });
        }
        if harp::utils::r_typeof(reparsed) != kind
            || has_attributes_besides(installed, &SOURCE_REFERENCES)?
            || has_attributes_besides(reparsed, &SOURCE_REFERENCES)?
        {
            return Ok(Self::Different);
        }
        let mut fidelity = Self::SameCode;
        let mut installed_node = installed;
        let mut reparsed_node = reparsed;
        if kind == libr::LANGSXP {
            let callee = harp::object::r_node_car(reparsed);
            fidelity = Self::of(harp::object::r_node_car(installed), callee)?;
            if is_symbol(callee, "function") {
                let (Some(formals), Some(body)) =
                    (nth_argument(installed, 1), nth_argument(installed, 2))
                else {
                    return Ok(Self::Different);
                };
                let (Some(reparsed_formals), Some(reparsed_body)) =
                    (nth_argument(reparsed, 1), nth_argument(reparsed, 2))
                else {
                    return Ok(Self::Different);
                };
                return Ok(fidelity
                    .max(Self::of(formals, reparsed_formals)?)
                    .max(Self::of(body, reparsed_body)?));
            }
            installed_node = harp::object::r_node_cdr(installed);
            reparsed_node = harp::object::r_node_cdr(reparsed);
        }
        while is_node(installed_node) && is_node(reparsed_node) {
            if harp::object::r_node_tag(installed_node) != harp::object::r_node_tag(reparsed_node) {
                return Ok(Self::Different);
            }
            fidelity = fidelity.max(Self::of(
                harp::object::r_node_car(installed_node),
                harp::object::r_node_car(reparsed_node),
            )?);
            installed_node = harp::object::r_node_cdr(installed_node);
            reparsed_node = harp::object::r_node_cdr(reparsed_node);
        }
        Ok(if is_node(installed_node) || is_node(reparsed_node) {
            Self::Different
        } else {
            fidelity.max(Self::SameCode)
        })
    }
}

const SOURCE_REFERENCES: [&str; 3] = ["srcref", "srcfile", "wholeSrcref"];

fn has_attributes_besides(value: libr::SEXP, allowed: &[&str]) -> InspectionResult<bool> {
    Ok(super::walk::children(value)?.iter().any(
        |(step, _)| matches!(step, MemberStep::Attribute { name, .. } if !allowed.contains(&&**name)),
    ))
}

fn is_plain_data(value: libr::SEXP) -> InspectionResult<bool> {
    if RObject::view(value).is_s4() || has_attributes_besides(value, &["names"])? {
        return Ok(false);
    }
    match harp::utils::r_typeof(value) {
        libr::NILSXP
        | libr::LGLSXP
        | libr::INTSXP
        | libr::REALSXP
        | libr::CPLXSXP
        | libr::STRSXP
        | libr::RAWSXP => Ok(true),
        libr::VECSXP => super::walk::children(value)?
            .into_iter()
            .try_fold(true, |plain, (_, child)| Ok(plain && is_plain_data(child)?)),
        _ => Ok(false),
    }
}

fn is_node(value: libr::SEXP) -> bool {
    harp::utils::r_typeof(value) == libr::LISTSXP
}

fn is_symbol(value: libr::SEXP, name: &str) -> bool {
    harp::symbol::RSymbol::new(value).is_ok_and(|symbol| symbol == name)
}

fn function_parts(assignment: libr::SEXP) -> Option<(libr::SEXP, libr::SEXP)> {
    let definition = nth_argument(assignment, 2)?;
    Some((nth_argument(definition, 1)?, nth_argument(definition, 2)?))
}

fn nth_argument(call: libr::SEXP, position: usize) -> Option<libr::SEXP> {
    let mut node = call;
    if harp::utils::r_typeof(node) != libr::LANGSXP {
        return None;
    }
    for _ in 0..position {
        node = harp::object::r_node_cdr(node);
    }
    (harp::utils::r_typeof(node) == libr::LISTSXP).then(|| harp::object::r_node_car(node))
}

#[derive(Clone, Copy)]
enum PromisePolicy {
    Force,
    Preserve,
}

#[derive(Clone, Copy)]
enum Site<'a> {
    Binding(&'a str),
    Member,
}

pub(super) type Identify<'a> = &'a mut dyn FnMut(libr::SEXP) -> InspectionResult<EnvironmentLabel>;

pub(super) struct ObjectScanner<'a> {
    image_environment: libr::SEXP,
    package: &'a str,
    identify: Identify<'a>,
    delivered: &'a HashSet<EnvironmentLabel>,
    inventoried: HashSet<EnvironmentLabel>,
    walking: HashSet<libr::SEXP>,
    private_environments: HashMap<EnvironmentLabel, PrivateEnvironmentImage>,
    normalizations: Vec<WorkerNormalization>,
}

pub(super) struct ScanOutcome {
    pub(super) private_environments: HashMap<EnvironmentLabel, PrivateEnvironmentImage>,
    pub(super) normalizations: Vec<WorkerNormalization>,
}

impl<'a> ObjectScanner<'a> {
    pub(super) fn new(
        image_environment: libr::SEXP,
        package: &'a str,
        identify: Identify<'a>,
        delivered: &'a HashSet<EnvironmentLabel>,
    ) -> Self {
        Self {
            image_environment,
            package,
            identify,
            delivered,
            inventoried: HashSet::new(),
            walking: HashSet::new(),
            private_environments: HashMap::new(),
            normalizations: Vec::new(),
        }
    }

    pub(super) fn finish(self) -> ScanOutcome {
        ScanOutcome {
            private_environments: self.private_environments,
            normalizations: self.normalizations,
        }
    }

    pub(super) fn top_binding(
        &mut self,
        name: &str,
        origin: BindingOrigin,
        value: BindingValue,
    ) -> InspectionResult<BindingImage> {
        Ok(BindingImage {
            name: name.into(),
            origin,
            object: self.scan_binding(name, value, PromisePolicy::Force)?,
        })
    }

    pub(super) fn delayed_binding(
        &mut self,
        name: &str,
        delayed: &DelayedBinding,
    ) -> InspectionResult<BindingImage> {
        let mut object = self.scan_value(
            delayed.function.sexp,
            &MemberPath::root(),
            Site::Binding(name),
            0,
        )?;
        let expression = object
            .closure
            .take()
            .ok_or("a delayed binding has no expression")?;
        object.environment = None;
        object.object_kind = ObjectKind::Promise;
        object.representation = BindingRepresentation::Delayed { expression };
        Ok(BindingImage {
            name: name.into(),
            origin: BindingOrigin::Code,
            object,
        })
    }

    fn private_binding(
        &mut self,
        name: &str,
        value: BindingValue,
    ) -> InspectionResult<PrivateBindingImage> {
        Ok(PrivateBindingImage {
            name: name.into(),
            object: self.scan_binding(name, value, PromisePolicy::Preserve)?,
        })
    }

    fn scan_binding(
        &mut self,
        name: &str,
        value: BindingValue,
        policy: PromisePolicy,
    ) -> InspectionResult<ObjectImage> {
        let (representation, object) = match value {
            BindingValue::Active { .. } => {
                return Ok(ObjectImage::of_kind(
                    BindingRepresentation::ActiveBinding,
                    ObjectKind::ActiveBinding,
                ));
            }
            BindingValue::Altrep { object, .. } => (
                BindingRepresentation::Altrep {
                    class: harp::utils::r_altrep_class(object.sexp),
                },
                object,
            ),
            BindingValue::Promise { promise } => match policy {
                PromisePolicy::Force => (
                    BindingRepresentation::LazyLoadPromise,
                    harp::utils::r_promise_force_with_rollback(promise.sexp).map_err(|error| {
                        format!("failed to force demanded {}::{name}: {error}", self.package)
                    })?,
                ),
                PromisePolicy::Preserve if !harp::utils::r_promise_is_forced(promise.sexp) => {
                    return Ok(unforced_promise_image());
                }
                PromisePolicy::Preserve => (
                    BindingRepresentation::Promise { forced: true },
                    RObject::from(harp::utils::r_promise_value(promise.sexp)),
                ),
            },
            BindingValue::Standard { object } => (BindingRepresentation::Value, object),
        };
        let mut image =
            self.scan_value(object.sexp, &MemberPath::root(), Site::Binding(name), 0)?;
        image.representation = representation;
        image.value = self.stored_value(object.sexp)?;
        image.classes = object
            .class()?
            .unwrap_or_default()
            .into_iter()
            .map(ClassName::from)
            .collect();
        image.uniquely_named_closures = uniquely_named_closures(&object);
        Ok(image)
    }

    fn stored_value(&mut self, value: libr::SEXP) -> InspectionResult<StoredValue> {
        let mut label_of = |environment| self.environment_ref(environment).map(Some);
        ValueReader::new(&mut label_of).read(value)
    }

    fn scan_value(
        &mut self,
        value: libr::SEXP,
        path: &MemberPath,
        site: Site<'_>,
        depth: usize,
    ) -> InspectionResult<ObjectImage> {
        if depth > MAX_DEPTH {
            return Ok(issue_image(
                ObjectKind::Unsupported(UnsupportedObject::DepthLimit),
                path,
                ObjectIssueKind::ObjectDepth,
                "object graph exceeds 128 levels",
            ));
        }
        let kind = harp::utils::r_typeof(value);
        let mut image = ObjectImage::of_kind(BindingRepresentation::Value, object_kind(value));
        if !self.walking.insert(value) {
            if kind == libr::ENVSXP {
                self.scan_environment(&mut image, value, path, site, false)?;
            }
            return Ok(image);
        }
        if harp::utils::r_is_altrep(value) {
            image.object_kind = ObjectKind::Altrep;
            image.issues = altrep_issues(path, &harp::utils::r_altrep_class(value));
        }
        if RObject::view(value).is_s4() {
            image.held_classes = HeldClasses::Unknown;
            image.holds_s4 = true;
        }
        let mut parsed_code = false;
        match kind {
            libr::CLOSXP => {
                let reparsed = self.scan_closure(&mut image, value, path, site)?;
                parsed_code = reparsed.is_exact();
                image.source_alters_closure = reparsed.source_alters_closure();
            }
            libr::BUILTINSXP | libr::SPECIALSXP => {
                image
                    .primitive_dispatch
                    .push(crate::dispatch::primitive(value)?);
            }
            libr::ENVSXP => self.scan_environment(&mut image, value, path, site, true)?,
            libr::EXTPTRSXP => image.issues.push(member_issue(
                path,
                ObjectIssueKind::ExternalPointer,
                "external pointer",
            )),
            libr::WEAKREFSXP => image.issues.push(member_issue(
                path,
                ObjectIssueKind::WeakReference,
                "weak reference",
            )),
            libr::PROMSXP => image.issues.push(member_issue(
                path,
                ObjectIssueKind::UnforcedPromise,
                "nested promise is preserved without forcing",
            )),
            _ => {}
        }
        if let ObjectKind::Unsupported(kind) = image.object_kind {
            image.issues.push(member_issue(
                path,
                ObjectIssueKind::UnsupportedKind,
                &kind.to_string(),
            ));
        }
        for (step, child) in super::walk::children(value)? {
            if parsed_code && matches!(step, MemberStep::Formals | MemberStep::Body) {
                continue;
            }
            if let MemberStep::Attribute { name, .. } = &step {
                image.has_attributes = true;
                if &**name == "class" {
                    image.held_classes.absorb(classes_named_by(child));
                }
            }
            let member = self.scan_value(child, &path.child(step), Site::Member, depth + 1)?;
            image.absorb_members(member);
        }
        self.walking.remove(&value);
        Ok(image)
    }

    fn scan_closure(
        &mut self,
        image: &mut ObjectImage,
        value: libr::SEXP,
        path: &MemberPath,
        site: Site<'_>,
    ) -> InspectionResult<ReparsedClosure> {
        let environment = self.environment_ref(harp::r::fn_env(value))?;
        let source = self.deparse(site, value)?;
        let reparsed = ReparsedClosure::of(value, &source)?;
        if reparsed.is_exact() {
            self.normalizations.push(WorkerNormalization {
                original: source.clone(),
                canonical: NormalizedSource {
                    source: source.clone(),
                    stable: true,
                },
            });
        } else if let Ok(canonical) = canonical_syntax(&source) {
            self.normalizations.push(WorkerNormalization {
                original: source.clone(),
                canonical,
            });
        }
        if reparsed.defaults == Reparsed::Different {
            image.issues.push(member_issue(
                path,
                ObjectIssueKind::SourceMismatch,
                "deparsed function does not preserve installed defaults",
            ));
        }
        let source = source.into();
        match site {
            Site::Binding(_) => {
                image.closure = Some(ClosureSource {
                    environment: environment.clone(),
                    source,
                });
            }
            Site::Member => image.embedded_closures.push(EmbeddedClosureSource {
                path: path.clone(),
                environment: environment.clone(),
                source,
            }),
        }
        image.environment = Some(environment);
        Ok(reparsed)
    }

    fn scan_environment(
        &mut self,
        image: &mut ObjectImage,
        value: libr::SEXP,
        path: &MemberPath,
        site: Site<'_>,
        report_identity: bool,
    ) -> InspectionResult<()> {
        let environment = self.environment_ref(value)?;
        if matches!(site, Site::Member) && !environment.is_unsupported() {
            image.embedded_environments.push(EmbeddedEnvironmentRef {
                path: path.clone(),
                environment: environment.clone(),
            });
        }
        if report_identity && let EnvironmentLabel::Unsupported(detail) = &environment {
            image.issues.push(ObjectIssue {
                path: path.clone(),
                kind: ObjectIssueKind::EnvironmentIdentity,
                detail: detail.to_string(),
            });
        }
        image.environment = Some(environment);
        Ok(())
    }

    fn deparse(&self, site: Site<'_>, value: libr::SEXP) -> InspectionResult<String> {
        let name = match site {
            Site::Binding(name) => name,
            Site::Member => ".slinker_embedded",
        };
        harp::RFunction::new("", ".slinker_deparse_closure")
            .add(name)
            .add(value)
            .call()
            .and_then(String::try_from)
            .map_err(InspectionError::from)
    }

    fn environment_ref(&mut self, environment: libr::SEXP) -> InspectionResult<EnvironmentLabel> {
        if let Some(label) = self.distinguished_environment(environment)? {
            return Ok(label);
        }
        let label = (self.identify)(environment)?;
        if self.delivered.contains(&label) || !self.inventoried.insert(label.clone()) {
            return Ok(label);
        }
        self.inventory_private(environment, &label)?;
        Ok(label)
    }

    fn distinguished_environment(
        &self,
        environment: libr::SEXP,
    ) -> InspectionResult<Option<EnvironmentLabel>> {
        let envs = &*harp::environment::R_ENVS;
        let label = if environment == self.image_environment {
            EnvironmentLabel::namespace(self.package)
        } else if environment == envs.base_ns {
            EnvironmentLabel::namespace("base")
        } else if environment == envs.base {
            EnvironmentLabel::base()
        } else if environment == envs.empty {
            EnvironmentLabel::empty()
        } else if environment == envs.global {
            EnvironmentLabel::unsupported("global")
        } else if harp::utils::r_env_is_ns_env(environment) {
            EnvironmentLabel::namespace(&harp::utils::r_envir_name(environment)?)
        } else if harp::utils::r_env_is_pkg_env(environment) {
            EnvironmentLabel::unsupported(&harp::utils::r_envir_name(environment)?)
        } else {
            return Ok(None);
        };
        Ok(Some(label))
    }

    fn inventory_private(
        &mut self,
        environment: libr::SEXP,
        label: &EnvironmentLabel,
    ) -> InspectionResult<()> {
        let parent = self.environment_ref(harp::r::env_parent(environment))?;
        let bindings = harp::environment::Environment::view(environment)
            .iter()
            .map(|binding| {
                let binding = binding?;
                let name = String::from(binding.name);
                let image = self.private_binding(&name, binding.value)?;
                Ok((BindingName::from(name), image))
            })
            .collect::<InspectionResult<HashMap<_, _>>>()?;
        self.private_environments.insert(
            label.clone(),
            PrivateEnvironmentImage {
                id: label.clone(),
                parent,
                bindings,
            },
        );
        Ok(())
    }
}

fn classes_named_by(attribute: libr::SEXP) -> HeldClasses {
    match Vec::<String>::try_from(RObject::view(attribute)) {
        Ok(classes) => HeldClasses::Known(classes.into_iter().map(ClassName::from).collect()),
        Err(_) => HeldClasses::Unknown,
    }
}

fn uniquely_named_closures(object: &RObject) -> BTreeMap<BindingName, NonZeroUsize> {
    if harp::utils::r_typeof(object.sexp) != libr::VECSXP || object.is_s4() || object.is_altrep() {
        return BTreeMap::new();
    }
    let names = object.names().unwrap_or_default();
    let mut uses = HashMap::<&str, usize>::new();
    for name in names.iter().flatten() {
        *uses.entry(name).or_default() += 1;
    }
    names
        .iter()
        .zip(0..harp::object::r_length(object.sexp))
        .filter_map(|(name, index)| {
            let name = name.as_deref().filter(|name| !name.is_empty())?;
            let is_closure =
                harp::utils::r_typeof(harp::object::list_get(object.sexp, index)) == libr::CLOSXP;
            let position = NonZeroUsize::new(usize::try_from(index).ok()?.checked_add(1)?)?;
            (is_closure && uses[name] == 1).then(|| (BindingName::from(name), position))
        })
        .collect()
}

fn member_issue(path: &MemberPath, kind: ObjectIssueKind, detail: &str) -> ObjectIssue {
    ObjectIssue {
        path: path.clone(),
        kind,
        detail: detail.into(),
    }
}

fn issue_image(
    kind: ObjectKind,
    path: &MemberPath,
    issue: ObjectIssueKind,
    detail: &str,
) -> ObjectImage {
    let mut image = ObjectImage::of_kind(BindingRepresentation::Value, kind);
    image.issues.push(member_issue(path, issue, detail));
    image
}

fn altrep_issues(path: &MemberPath, class: &str) -> Vec<ObjectIssue> {
    if class.starts_with("base::") {
        return Vec::new();
    }
    vec![member_issue(path, ObjectIssueKind::Altrep, class)]
}

fn unforced_promise_image() -> ObjectImage {
    let mut image = ObjectImage::of_kind(
        BindingRepresentation::Promise { forced: false },
        ObjectKind::Promise,
    );
    image.issues.push(member_issue(
        &MemberPath::root(),
        ObjectIssueKind::UnforcedPromise,
        "nested promise is preserved without forcing",
    ));
    image
}

fn object_kind(value: libr::SEXP) -> ObjectKind {
    match harp::utils::r_typeof(value) {
        libr::NILSXP => ObjectKind::Null,
        libr::CLOSXP => ObjectKind::Closure,
        libr::LGLSXP => ObjectKind::Logical,
        libr::INTSXP => ObjectKind::Integer,
        libr::REALSXP => ObjectKind::Double,
        libr::CPLXSXP => ObjectKind::Complex,
        libr::STRSXP => ObjectKind::Character,
        libr::RAWSXP => ObjectKind::Raw,
        libr::SYMSXP => ObjectKind::Symbol,
        libr::VECSXP => ObjectKind::List,
        libr::LISTSXP => ObjectKind::Pairlist,
        libr::LANGSXP => ObjectKind::Language,
        libr::EXPRSXP => ObjectKind::Expression,
        libr::ENVSXP => ObjectKind::Environment,
        libr::BUILTINSXP => ObjectKind::Builtin,
        libr::SPECIALSXP => ObjectKind::Special,
        libr::PROMSXP => ObjectKind::Promise,
        libr::EXTPTRSXP => ObjectKind::ExternalPointer,
        libr::WEAKREFSXP => ObjectKind::WeakReference,
        code => ObjectKind::Unsupported(UnsupportedObject::SexpType(code)),
    }
}
