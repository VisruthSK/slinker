mod base;
mod call;
mod dispatch;
mod environment;
mod evaluate;
mod failure;
mod internal;
mod log;
mod outside_return;
mod stored;
mod value;

use super::state::AnalyzerState;
use crate::package::PackageProvider;
use crate::package::{
    Atom, BindingName, ClassName, EnvironmentLabel, ObjectImage, PackageId,
    PrivateEnvironmentImage, ValueData,
};
use crate::syntax::code::{Code, FunctionCode};
use crate::syntax::{SourceKey, Sources, Span};
use call::{Frame, FrameKey};
use environment::{
    Argument, Environments, FrameId, Marks, Missing, Moment, Noted, Openness, Place, Promise, Slot,
};
use log::{Entry, EvaluationId, Summary};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use value::{ClassSet, Closure, DispatchClasses, Owner, Part, Value};

const STACK_BYTES: usize = 1 << 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Cover {
    None,
    Function,
    Hook,
}

type Traced<T> = std::result::Result<T, Stop>;

enum Stop {
    Failed(crate::Error),
    Restart,
    Unclean,
}

#[derive(Clone, Copy, Debug, Default)]
struct Attempt {
    doubts: usize,
    is_unclean: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Finding {
    Effect(Atom),
    UnknownFunction(Atom),
    UnknownCode(Atom),
    Contradiction(Atom),
    UnprovenLibrary(Atom),
    ReplacesFunction(Atom),
}

#[derive(Default)]
struct Evaluation {
    value: Value,
    marks: Marks,
    log: Vec<Entry>,
    summary: Summary,
    noted: Noted,
    started_at: Moment,
    checked_in: usize,
    is_running: bool,
    was_used_early: bool,
}

#[derive(Clone, Debug)]
pub(super) struct TracedFinding {
    pub(super) finding: Finding,
    pub(super) hook: PackageId,
    pub(super) written: Option<Written>,
    pub(super) route: Vec<Atom>,
}

#[derive(Clone, Debug)]
pub(super) struct Written {
    pub(super) package: PackageId,
    pub(super) key: SourceKey,
    pub(super) text: Arc<str>,
    pub(super) start: usize,
    pub(super) end: usize,
}

impl TracedFinding {
    pub(super) fn sets_options(&self) -> bool {
        matches!(&self.finding, Finding::Effect(name) if &**name == "options")
    }
}

impl std::fmt::Display for TracedFinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.finding {
            Finding::Effect(name) => write!(
                f,
                "Linked load hook runs `{name}`, whose effect on the R session slinker does not reproduce"
            ),
            Finding::UnknownFunction(name) => write!(
                f,
                "Linked load hook runs a function slinker cannot follow: `{name}`"
            ),
            Finding::UnknownCode(code) => {
                write!(
                    f,
                    "Linked load hook does what slinker cannot follow: `{code}`"
                )
            }
            Finding::Contradiction(name) => write!(
                f,
                "a function declared `idempotent()` always runs `{name}`, which shows its output again"
            ),
            Finding::ReplacesFunction(name) => write!(
                f,
                "Linked load hook may replace the function `{name}` with a name, and code that passes the function on would pass the name"
            ),
            Finding::UnprovenLibrary(package) => write!(
                f,
                "Linked load hook runs compiled code of `{package}`, which slinker cannot prove"
            ),
        }?;
        if !self.route.is_empty() {
            write!(f, ", through {}", self.route.join(" > "))?;
        }
        if self.sets_options() {
            write!(
                f,
                "; `--private-option PKG::OPTION` accepts a statement that sets one option"
            )?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct LoadTrace {
    pub(super) findings: Vec<TracedFinding>,
    pub(super) called: BTreeSet<(Atom, Atom)>,
    pub(super) distinct_inputs: usize,
    pub(super) runs: usize,
}

#[cfg(feature = "profile")]
impl LoadTrace {
    pub(super) fn document(&self) -> serde_json::Value {
        let findings = self.findings.iter().map(ToString::to_string);
        let called = self
            .called
            .iter()
            .map(|(package, function)| format!("{package}::{function}"));
        serde_json::json!({
            "findings": findings.collect::<Vec<_>>(),
            "called": called.collect::<Vec<_>>(),
            "distinct_inputs": self.distinct_inputs,
            "runs": self.runs,
        })
    }
}

struct Tracer<'a, P: PackageProvider> {
    state: &'a AnalyzerState<P>,
    found_packages: BTreeSet<PackageId>,
    every_hook_is_covered: bool,
    hook: PackageId,
    clean_options: Option<Arc<BTreeMap<Atom, Value>>>,
    dispatching: Option<call::Dispatched>,
    idempotent: HashSet<(PackageId, BindingName)>,
    environments: Environments,
    domain: DispatchClasses,
    methods: dispatch::Methods,
    sources: Sources,
    origins: Vec<(Owner, Atom)>,
    objects: HashMap<(Owner, BindingName), Option<Arc<ObjectImage>>>,
    stored: HashMap<(Owner, BindingName), Option<Value>>,
    closures: HashMap<(Owner, BindingName), Option<Arc<Closure>>>,
    code: HashMap<(Owner, SourceKey, Atom), Option<Code>>,
    private_environments: HashMap<(PackageId, EnvironmentLabel), Arc<PrivateEnvironmentImage>>,
    looks_up_names: HashMap<(Owner, BindingName), bool>,
    every_class: ClassSet,
    classes_from_base: ClassSet,
    methods_by_name: HashMap<(Atom, Owner), ClassSet>,
    imported: HashMap<PackageId, HashMap<Atom, stored::Imported>>,
    unfollowable: HashSet<dispatch::OnUnknownObject>,
    options: BTreeMap<Atom, Value>,
    any_option_may_be_set: bool,
    frames: Vec<Frame>,
    frame_at: HashMap<FrameKey, FrameId>,
    variants: HashMap<call::Callee, usize>,
    told_apart_by_caller: HashSet<call::Callee>,
    inspects_arguments: HashMap<Span, bool>,
    stack: Vec<FrameId>,
    frame: Option<FrameId>,
    site_running: Option<Span>,
    evaluations: Vec<Evaluation>,
    evaluation_at: HashMap<(Arc<Promise>, Option<u64>, bool), EvaluationId>,
    log: Vec<Entry>,
    hook_logs: Vec<(PackageId, Vec<Entry>)>,
    pass: usize,
    runs: usize,
    everything_changed_at: Moment,
    exits: usize,
    handlers: usize,
    watchers: usize,
    is_watched: bool,
    endings: HashMap<(Owner, BindingName), failure::Ending>,
    named_by: HashMap<failure::Function, Option<Arc<[failure::Function]>>>,
    without_outside_return: BTreeSet<failure::Function>,
    may_leave_otherwise: HashMap<Arc<FunctionCode>, bool>,
    cleanups: usize,
    cover: Cover,
    alternatives: usize,
    exits_elsewhere: usize,
    outside_classes_named: usize,
    attempt: Option<Attempt>,
}

impl<P: PackageProvider + Sync> AnalyzerState<P> {
    pub(super) fn trace_load_hooks(
        &self,
        hooks: &[PackageId],
        idempotent: &HashSet<(PackageId, BindingName)>,
        passed_by_value: &HashSet<(PackageId, BindingName)>,
    ) -> crate::Result<LoadTrace> {
        let Some(first) = hooks.first() else {
            return Ok(LoadTrace::default());
        };
        std::thread::scope(|scope| {
            std::thread::Builder::new()
                .stack_size(STACK_BYTES)
                .spawn_scoped(scope, || {
                    self.trace_on_this_thread(*first, hooks, idempotent, passed_by_value)
                })
                .map_err(|error| {
                    crate::Error::Analysis(format!("failed to start the load trace: {error}"))
                })?
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        })
    }

    fn trace_on_this_thread(
        &self,
        first: PackageId,
        hooks: &[PackageId],
        idempotent: &HashSet<(PackageId, BindingName)>,
        passed_by_value: &HashSet<(PackageId, BindingName)>,
    ) -> crate::Result<LoadTrace> {
        let mut classes = BTreeSet::new();
        let mut packages = BTreeSet::new();
        loop {
            let packages_before: BTreeSet<PackageId> = packages.clone();
            let mut tracer =
                Tracer::new(self, first, hooks, idempotent.clone(), classes, packages)?;
            match tracer.settle_hooks(hooks) {
                Ok(()) => {
                    let mut trace = tracer.finish();
                    trace
                        .findings
                        .extend(tracer.replaced_functions(passed_by_value));
                    return Ok(trace);
                }
                Err(Stop::Failed(error)) => return Err(error),
                Err(Stop::Unclean) => {
                    return Err(crate::Error::Analysis(
                        "the load trace gave up outside an attempt".into(),
                    ));
                }
                Err(Stop::Restart) => {
                    if let Some(path) = std::env::var_os("SLINKER_DBG") {
                        use std::io::Write as _;
                        let mut out = std::fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(path)
                            .unwrap();
                        let known = packages_before.clone();
                        writeln!(
                            out,
                            "RESTART runs {} new classes {:?} packages {:?} route {}",
                            tracer.runs,
                            tracer
                                .domain
                                .0
                                .iter()
                                .filter(|class| !tracer.every_class.contains(*class))
                                .collect::<Vec<_>>(),
                            tracer
                                .found_packages
                                .iter()
                                .filter(|package| !known.contains(*package))
                                .map(|package| self.packages.name(*package).to_string())
                                .collect::<Vec<_>>(),
                            tracer
                                .stack
                                .iter()
                                .rev()
                                .take(9)
                                .map(|f| tracer.frames[f.0].label.to_string())
                                .collect::<Vec<_>>()
                                .join("<")
                        )
                        .unwrap();
                    }
                    classes = tracer.domain.0;
                    packages = tracer.found_packages;
                }
            }
        }
    }
}

impl<'a, P: PackageProvider> Tracer<'a, P> {
    fn new(
        state: &'a AnalyzerState<P>,
        first: PackageId,
        hooks: &[PackageId],
        idempotent: HashSet<(PackageId, BindingName)>,
        classes: BTreeSet<ClassName>,
        found_packages: BTreeSet<PackageId>,
    ) -> crate::Result<Self> {
        let every_hook_is_covered = hooks
            .iter()
            .all(|package| idempotent.contains(&(*package, ".onLoad".into())));
        let methods = dispatch::Methods::installed(state, &found_packages)?;
        let mut domain = DispatchClasses::from(classes);
        domain.0.extend(methods.classes_that_matter());
        let every_class = domain.0.clone();
        let classes_from_base = every_class
            .iter()
            .filter(|class| methods.may_come_from_base(class))
            .cloned()
            .collect::<BTreeSet<_>>();
        if let Some(path) = std::env::var_os("SLINKER_DBG") {
            use std::io::Write as _;
            let mut out = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .unwrap();
            writeln!(
                out,
                "COLLIDE replace {} base {} matter {} both {:?}",
                methods.replace_base,
                classes_from_base.len(),
                domain.0.len(),
                classes_from_base
                    .iter()
                    .filter(|class| methods.reached_from_base.contains(*class))
                    .collect::<Vec<_>>()
            )
            .unwrap();
        }
        Ok(Self {
            state,
            found_packages,
            every_hook_is_covered,
            hook: first,
            clean_options: None,
            dispatching: None,
            idempotent,
            environments: Environments::default(),
            domain,
            methods,
            sources: Sources::default(),
            origins: Vec::new(),
            objects: HashMap::new(),
            stored: HashMap::new(),
            closures: HashMap::new(),
            code: HashMap::new(),
            private_environments: HashMap::new(),
            looks_up_names: HashMap::new(),
            every_class: every_class.into(),
            classes_from_base: classes_from_base.into(),
            methods_by_name: HashMap::new(),
            imported: HashMap::new(),
            unfollowable: HashSet::new(),
            options: BTreeMap::new(),
            any_option_may_be_set: false,
            frames: Vec::new(),
            frame_at: HashMap::new(),
            variants: HashMap::new(),
            told_apart_by_caller: HashSet::new(),
            inspects_arguments: HashMap::new(),
            stack: Vec::new(),
            frame: None,
            site_running: None,
            evaluations: Vec::new(),
            evaluation_at: HashMap::new(),
            log: Vec::new(),
            hook_logs: Vec::new(),
            pass: 0,
            runs: 0,
            everything_changed_at: 0,
            exits: 0,
            handlers: 0,
            watchers: 0,
            is_watched: false,
            endings: HashMap::new(),
            named_by: HashMap::new(),
            without_outside_return: BTreeSet::new(),
            may_leave_otherwise: HashMap::new(),
            cleanups: 0,
            cover: Cover::None,
            alternatives: 0,
            exits_elsewhere: 0,
            outside_classes_named: 0,
            attempt: None,
        })
    }

    fn settle_hooks(&mut self, hooks: &[PackageId]) -> Traced<()> {
        loop {
            self.pass += 1;
            let before = self.environments.now();
            self.hook_logs.clear();
            for package in hooks {
                self.run_hook(*package)?;
                let log = std::mem::take(&mut self.log);
                self.hook_logs.push((*package, log));
            }
            if self.environments.now() == before {
                return Ok(());
            }
        }
    }

    fn replaced_functions(
        &self,
        passed_by_value: &HashSet<(PackageId, BindingName)>,
    ) -> Vec<TracedFinding> {
        let mut replaced = passed_by_value
            .iter()
            .filter(|(package, name)| {
                self.environments
                    .known_at(&Place::Namespace(*package))
                    .map(|namespace| self.environments.get(namespace))
                    .is_some_and(|namespace| {
                        let may_be_a_name = |value: &Value| {
                            value.may_be_anything()
                                || value.parts().iter().any(|part| match part {
                                    Part::Constant(value) => {
                                        matches!(value.data, ValueData::Character(_))
                                    }
                                    Part::Function(_)
                                    | Part::Installed(..)
                                    | Part::Environment(_) => false,
                                    Part::Code(_)
                                    | Part::AnyCode
                                    | Part::Plain
                                    | Part::Inert(_)
                                    | Part::Object(_)
                                    | Part::RoutineAddress(_)
                                    | Part::Unfollowed => true,
                                })
                        };
                        namespace.openness == Openness::MayHoldAnything
                            || may_be_a_name(&namespace.under_unknown_names)
                            || namespace
                                .bindings
                                .get(name.as_str())
                                .is_some_and(|binding| {
                                    may_be_a_name(&binding.value)
                                        || !binding.computed_by.is_impossible()
                                        || !binding.promises.is_empty()
                                })
                    })
            })
            .collect::<Vec<_>>();
        replaced.sort();
        replaced
            .into_iter()
            .map(|(package, name)| TracedFinding {
                finding: Finding::ReplacesFunction(name.as_str().into()),
                hook: *package,
                written: None,
                route: vec![".onLoad".into()],
            })
            .collect()
    }

    fn everything_changed(&mut self) {
        self.everything_changed_at = self.environments.advance();
    }

    fn run_hook(&mut self, package: PackageId) -> Traced<()> {
        let owner = Owner::Package(package);
        self.frame = None;
        self.hook = package;
        let global = self.global();
        let name = self.package_name(owner);
        self.call_value(
            &Part::Installed(owner, ".onLoad".into()).into(),
            &[
                Argument::known(Value::plain()),
                Argument::known(Value::string(name)),
            ],
            global,
            &call::Site::hook(package),
        )?;
        Ok(())
    }

    fn report(&mut self, finding: Finding) {
        if self.cover == Cover::None {
            self.log_finding(finding, false);
        }
    }

    fn report_about(&mut self, value: &Value, finding: Finding) {
        if value.is_unfollowed() {
            self.leave_unreported(finding);
        } else {
            self.report(finding);
        }
    }

    fn leave_unreported(&mut self, finding: Finding) {
        if self.cover == Cover::None {
            self.log_not_followed(finding);
        }
    }

    fn report_unlisted(&mut self, name: &str) {
        if self.cover == Cover::None {
            self.log_finding(Finding::Effect(name.into()), true);
        }
    }

    fn is_linked(&self, owner: Owner) -> bool {
        matches!(owner, Owner::Package(package)
            if self.state.packages.role(package) == crate::package::PackageRole::Linked)
    }

    fn unfollowed(&self) -> Value {
        if self.follows_unknown_calls() {
            Value::unknown()
        } else {
            Value::unfollowed()
        }
    }

    fn text(&self, code: &Code) -> Atom {
        const SHOWN: usize = 60;
        let span = match code {
            Code::Call(call) => &call.span,
            Code::Function(function) => &function.span,
            Code::Name(name) => return name.clone(),
            _ => return "a constant".into(),
        };
        let text = self.sources.text(span).unwrap_or_default();
        let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
        match line.char_indices().nth(SHOWN) {
            Some((end, _)) => format!("{}...", &line[..end]).into(),
            None => line.into(),
        }
    }

    fn force(&mut self, promise: &Arc<Promise>) -> Traced<Value> {
        let evaluation = self.evaluated(promise)?;
        self.log_evaluation(evaluation);
        let evaluated = &self.evaluations[evaluation.0];
        let (value, marks) = (evaluated.value.clone(), evaluated.marks);
        self.count_marks(marks);
        Ok(value)
    }

    fn use_slot(&mut self, slot: Slot) {
        self.log_use(slot.frame, slot.position);
        self.count_marks(slot.marks);
    }

    fn count_marks(&mut self, marks: Marks) {
        self.exits_elsewhere += usize::from(marks.leaves_elsewhere);
        self.outside_classes_named += usize::from(marks.names_outside_classes);
    }

    fn evaluated(&mut self, promise: &Arc<Promise>) -> Traced<EvaluationId> {
        let version = self
            .environments
            .get(promise.environment)
            .flow
            .as_ref()
            .map(|flow| flow.version);
        let key = (Arc::clone(promise), version, self.may_survive_a_failure());
        let id = match self.evaluation_at.get(&key) {
            Some(known) => *known,
            None => {
                let id = EvaluationId(self.evaluations.len());
                self.evaluations.push(Evaluation::default());
                self.evaluation_at.insert(key, id);
                id
            }
        };
        if self.evaluations[id.0].is_running {
            self.evaluations[id.0].was_used_early = true;
            return Ok(id);
        }
        if !self.is_evaluation_current(id) {
            self.evaluations[id.0].is_running = true;
            let settled = self.settle_evaluation(id, promise);
            self.evaluations[id.0].is_running = false;
            settled?;
        }
        let noted = std::mem::take(&mut self.evaluations[id.0].noted);
        self.environments.note_all(&noted);
        self.evaluations[id.0].noted = noted;
        Ok(id)
    }

    fn settle_evaluation(&mut self, id: EvaluationId, promise: &Promise) -> Traced<()> {
        loop {
            self.evaluations[id.0].was_used_early = false;
            let grew = self.evaluate_promise(id, promise)?;
            if !(grew && self.evaluations[id.0].was_used_early) {
                return Ok(());
            }
        }
    }

    fn is_evaluation_current(&mut self, id: EvaluationId) -> bool {
        let evaluation = &self.evaluations[id.0];
        if evaluation.checked_in == 0
            || !self.have_kept_their_results(&evaluation.noted)
            || !self.environments.are_unchanged(&evaluation.noted)
        {
            return false;
        }
        if evaluation.checked_in == self.pass {
            return true;
        }
        if evaluation.started_at < self.everything_changed_at {
            return false;
        }
        let noted = std::mem::take(&mut self.evaluations[id.0].noted);
        let is_current = self.are_calls_current(&noted);
        self.evaluations[id.0].noted = noted;
        if is_current {
            self.evaluations[id.0].checked_in = self.pass;
        }
        is_current
    }

    fn evaluate_promise(&mut self, id: EvaluationId, promise: &Promise) -> Traced<bool> {
        if let Some(flow) = &mut self.environments.get_mut(promise.environment).flow {
            flow.promises_running += 1;
        }
        let started_at = self.environments.now();
        let noted = self.environments.begin_noting();
        let may_survive = self.may_survive_a_failure();
        let is_watched = std::mem::replace(&mut self.is_watched, may_survive);
        let watchers = std::mem::take(&mut self.watchers);
        let frame = std::mem::replace(&mut self.frame, promise.frame);
        let site = self.site_running.take();
        let written_in = promise
            .frame
            .map_or(self.cover, |frame| self.frames[frame.0].cover);
        let cover = std::mem::replace(&mut self.cover, written_in);
        let log = std::mem::take(&mut self.log);
        let handlers = std::mem::take(&mut self.handlers);
        let cleanups = std::mem::take(&mut self.cleanups);
        let exits = (self.exits, self.exits_elsewhere);
        let named = self.outside_classes_named;
        let value = self.in_doubt(|tracer| tracer.evaluate(&promise.code, promise.environment));
        let marks = Marks {
            leaves_elsewhere: (self.exits, self.exits_elsewhere) != exits,
            names_outside_classes: self.outside_classes_named != named,
            missing: match &promise.code {
                Code::Name(name) => {
                    self.missing_under(name, promise.environment, &mut BTreeSet::new())
                }
                _ => Missing::Never,
            },
        };
        (self.exits, self.exits_elsewhere) = exits;
        self.outside_classes_named = named;
        self.handlers = handlers;
        self.watchers = watchers;
        self.is_watched = is_watched;
        self.cleanups = cleanups;
        let log = std::mem::replace(&mut self.log, log);
        self.cover = cover;
        self.site_running = site;
        self.frame = frame;
        let noted = self.environments.end_noting(noted);
        if let Some(flow) = &mut self.environments.get_mut(promise.environment).flow {
            flow.promises_running -= 1;
        }
        let value = match value {
            Ok(value) => value,
            Err(stop) => {
                self.evaluations[id.0].checked_in = 0;
                return Err(stop);
            }
        };
        let summary = self.summarize(&log);
        let evaluation = &mut self.evaluations[id.0];
        let value = self.domain.join(&evaluation.value, &value);
        let grew = !value.is_same_as(&evaluation.value);
        evaluation.value = value;
        evaluation.marks = marks;
        evaluation.log = log;
        evaluation.summary = summary;
        evaluation.noted = noted;
        evaluation.started_at = started_at;
        evaluation.checked_in = self.pass;
        Ok(grew)
    }
}
