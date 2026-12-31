mod base;
mod call;
mod dispatch;
mod environment;
mod evaluate;
mod internal;
mod stored;
mod value;

use super::state::AnalyzerState;
use crate::package::PackageProvider;
use crate::package::{
    Atom, BindingName, ClassName, EnvironmentLabel, ObjectImage, PackageId, PrivateEnvironmentImage,
};
use crate::syntax::code::Code;
use crate::syntax::{SourceId, SourceKey, Sources, Span};
use call::{Frame, FrameKey};
use environment::{Argument, Environments, FrameId, Promise};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use value::{Closure, DispatchClasses, Owner, Part, Value};

const TRACED_CALLS: usize = 2_500;
const GIVEN_UP_CALLS: usize = 5_000;
const PLATFORM_CALLS: usize = 300;
const TRACED_STEPS: usize = 4_000_000;
const PASSES: usize = 40;
const STACK_BYTES: usize = 1 << 30;

#[derive(Clone, Copy, Debug)]
struct CallsLeft {
    count: usize,
    of: Limited,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Limited {
    PlatformCalls,
    AllCalls,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Cover {
    None,
    Function,
    Hook,
}

type Traced<T> = std::result::Result<T, Stop>;

enum Stop {
    Failed(crate::Error),
    TooLong { route: Vec<Atom> },
    PlatformTooLong,
    Restart,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Finding {
    Effect(Atom),
    UnknownFunction(Atom),
    UnknownCode(Atom),
    Contradiction(Atom),
    AlwaysFails,
    UnprovenLibrary(Atom),
    TooLong,
}

struct Forced {
    value: Value,
    leaves_elsewhere: bool,
    names_outside_classes: bool,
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
            Finding::AlwaysFails => {
                write!(f, "Linked load hook always ends in an error")
            }
            Finding::UnprovenLibrary(package) => write!(
                f,
                "Linked load hook runs compiled code of `{package}`, which slinker cannot prove"
            ),
            Finding::TooLong => write!(
                f,
                "Linked load hook runs more code than slinker follows, which is {TRACED_CALLS} calls"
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
        })
    }
}

struct Reported {
    hook: PackageId,
    route: Vec<Atom>,
    survives_errors: bool,
}

enum Logged {
    Promise(PromiseKey),
    Frame(FrameId),
    Finding(Finding, Option<Span>),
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
    too_long: HashSet<(BindingName, Option<SpanKey>)>,
    calls_left: Option<CallsLeft>,
    unfollowable_generics: HashSet<(Owner, Atom)>,
    given_up: usize,
    options: BTreeMap<Atom, Value>,
    any_option_may_be_set: bool,
    frames: Vec<Frame>,
    frame_at: HashMap<FrameKey, FrameId>,
    frame: Option<FrameId>,
    site_running: Option<Span>,
    running: HashSet<PromiseKey>,
    forced: HashMap<PromiseKey, Forced>,
    forced_before: HashMap<PromiseKey, Value>,
    found: BTreeMap<(Finding, Option<SpanKey>), Reported>,
    unreported: Option<(Finding, Vec<Atom>)>,
    log: Vec<Logged>,
    pass: usize,
    steps: usize,
    changed: bool,
    exits: usize,
    handlers: usize,
    cleanups: usize,
    cover: Cover,
    alternatives: usize,
    exits_elsewhere: usize,
    outside_classes_named: usize,
}

type PromiseKey = (Arc<Promise>, u64, bool);
type SpanKey = (usize, usize, usize);

fn span_key(span: &Span) -> SpanKey {
    (span.source.0, span.start, span.end)
}

impl<P: PackageProvider + Sync> AnalyzerState<P> {
    pub(super) fn trace_load_hooks(
        &self,
        hooks: &[PackageId],
        idempotent: &HashSet<(PackageId, BindingName)>,
    ) -> crate::Result<LoadTrace> {
        let Some(first) = hooks.first() else {
            return Ok(LoadTrace::default());
        };
        std::thread::scope(|scope| {
            std::thread::Builder::new()
                .stack_size(STACK_BYTES)
                .spawn_scoped(scope, || {
                    self.trace_on_this_thread(*first, hooks, idempotent)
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
    ) -> crate::Result<LoadTrace> {
        let mut classes = BTreeSet::new();
        let mut packages = BTreeSet::new();
        loop {
            let mut tracer =
                Tracer::new(self, first, hooks, idempotent.clone(), classes, packages)?;
            match tracer.settle_hooks(hooks) {
                Ok(()) => return Ok(tracer.finish(None)),
                Err(Stop::Failed(error)) => return Err(error),
                Err(Stop::TooLong { route }) => return Ok(tracer.finish(Some(route))),
                Err(Stop::PlatformTooLong) => return Ok(tracer.finish(Some(Vec::new()))),
                Err(Stop::Restart) => {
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
        let mut domain = DispatchClasses(classes);
        domain.0.extend(methods.classes_that_matter());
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
            too_long: HashSet::new(),
            calls_left: None,
            unfollowable_generics: HashSet::new(),
            given_up: 0,
            options: BTreeMap::new(),
            any_option_may_be_set: false,
            frames: Vec::new(),
            frame_at: HashMap::new(),
            frame: None,
            site_running: None,
            running: HashSet::new(),
            forced: HashMap::new(),
            forced_before: HashMap::new(),
            found: BTreeMap::new(),
            unreported: None,
            log: Vec::new(),
            pass: 0,
            steps: 0,
            changed: false,
            exits: 0,
            handlers: 0,
            cleanups: 0,
            cover: Cover::None,
            alternatives: 0,
            exits_elsewhere: 0,
            outside_classes_named: 0,
        })
    }

    fn settle_hooks(&mut self, hooks: &[PackageId]) -> Traced<()> {
        for _ in 0..PASSES {
            self.pass += 1;
            self.changed = false;
            self.environments.changed = false;
            self.forced.clear();
            self.found.clear();
            self.unreported = None;
            self.log.clear();
            self.steps = 0;
            for package in hooks {
                self.run_hook(*package)?;
            }
            if !self.changed && !self.environments.changed {
                return Ok(());
            }
        }
        Err(Stop::TooLong { route: Vec::new() })
    }

    fn run_hook(&mut self, package: PackageId) -> Traced<()> {
        let owner = Owner::Package(package);
        self.frame = None;
        self.hook = package;
        let global = self.global();
        let name = self.package_name(owner);
        let result = self.call_value(
            &Part::Installed(owner, ".onLoad".into()).into(),
            &[
                Argument::known(Value::plain()),
                Argument::known(Value::string(name)),
            ],
            global,
            &call::Site::hook(package),
        )?;
        if result.is_impossible() {
            self.record(Finding::AlwaysFails);
        }
        Ok(())
    }

    fn finish(self, too_long: Option<Vec<Atom>>) -> LoadTrace {
        let hook = self.hook;
        let mut findings = Vec::new();
        for ((finding, span), reported) in &self.found {
            let written = span.and_then(|(source, start, end)| {
                let Owner::Package(package) = self.origins[source].0 else {
                    return None;
                };
                let source = self.sources.get(&SourceId(source))?;
                Some(Written {
                    package,
                    key: source.origin.key.clone(),
                    text: Arc::clone(&source.text),
                    start,
                    end,
                })
            });
            findings.push(TracedFinding {
                finding: finding.clone(),
                hook: reported.hook,
                written,
                route: reported.route.clone(),
            });
        }
        if findings.is_empty()
            && let Some((finding, route)) = self.unreported.clone()
        {
            findings.push(TracedFinding {
                finding,
                hook,
                written: None,
                route,
            });
        }
        if let Some(route) = too_long {
            findings.push(TracedFinding {
                finding: Finding::TooLong,
                hook,
                written: None,
                route,
            });
        }
        let called = self
            .frames
            .iter()
            .filter(|frame| frame.pass == self.pass)
            .map(|frame| (self.package_name(frame.owner), frame.label.clone()))
            .collect();
        LoadTrace { findings, called }
    }

    fn report(&mut self, finding: Finding) {
        if self.cover == Cover::None {
            self.record(finding);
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
            self.unreported.get_or_insert((finding, self.route()));
        }
    }

    fn record(&mut self, finding: Finding) {
        let span = match finding {
            Finding::UnprovenLibrary(_) => None,
            _ => self.linked_site(),
        };
        let mut route = self.route();
        let mut finding = finding;
        if matches!(
            finding,
            Finding::UnknownFunction(_) | Finding::UnknownCode(_)
        ) && let Some(depth) = self.platform_depth()
        {
            route.truncate(route.len() - depth);
            if let Some(called) = route.pop() {
                finding = Finding::UnknownFunction(called);
            }
        }
        let key = (finding.clone(), span.as_ref().map(span_key));
        let survives_errors = self.cleanups > 0;
        if let Some(known) = self.found.get_mut(&key) {
            known.survives_errors |= survives_errors;
            return;
        }
        self.found.insert(
            key,
            Reported {
                hook: self.hook,
                route,
                survives_errors,
            },
        );
        self.log.push(Logged::Finding(finding, span));
    }

    fn report_unlisted(&mut self, name: &str) {
        let route = self.route();
        let called = self
            .platform_depth()
            .and_then(|depth| route.get(route.len() - depth - 1).cloned())
            .unwrap_or_else(|| name.into());
        self.report(Finding::Effect(called));
    }

    fn platform_depth(&self) -> Option<usize> {
        std::iter::successors(self.frame, |frame| self.frames[frame.0].above)
            .take_while(|frame| self.is_platform(self.frames[frame.0].owner))
            .count()
            .checked_sub(1)
    }

    fn is_linked(&self, owner: Owner) -> bool {
        matches!(owner, Owner::Package(package)
            if self.state.packages.role(package) == crate::package::PackageRole::Linked)
    }

    fn linked_site(&self) -> Option<Span> {
        let mut next = self.frame;
        let mut span = self.site_running.clone();
        loop {
            if let Some(span) = &span
                && self.is_linked(self.origins[span.source.0].0)
            {
                return Some(span.clone());
            }
            let frame = &self.frames[next?.0];
            span.clone_from(&frame.called_at);
            next = frame.above;
        }
    }

    fn route(&self) -> Vec<Atom> {
        let mut route = std::iter::successors(self.frame, |frame| self.frames[frame.0].above)
            .map(|frame| self.frames[frame.0].label.clone())
            .collect::<Vec<_>>();
        route.reverse();
        route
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
        let version = self
            .environments
            .get(promise.environment)
            .flow
            .as_ref()
            .map_or(0, |flow| flow.version);
        let key = (Arc::clone(promise), version, self.handlers > 0);
        if let Some(forced) = self.forced.get(&key) {
            self.exits_elsewhere += usize::from(forced.leaves_elsewhere);
            self.outside_classes_named += usize::from(forced.names_outside_classes);
            return Ok(forced.value.clone());
        }
        if !self.running.insert(key.clone()) {
            return Ok(self.forced_before.get(&key).cloned().unwrap_or_default());
        }
        if let Some(flow) = &mut self.environments.get_mut(promise.environment).flow {
            flow.promises_running += 1;
        }
        let frame = std::mem::replace(&mut self.frame, promise.frame);
        let site = self.site_running.take();
        let written_in = promise
            .frame
            .map_or(self.cover, |frame| self.frames[frame.0].cover);
        let cover = std::mem::replace(&mut self.cover, written_in);
        let exits = (self.exits, self.exits_elsewhere);
        let named = self.outside_classes_named;
        let value = self.evaluate(&promise.code, promise.environment);
        let leaves_elsewhere = (self.exits, self.exits_elsewhere) != exits;
        self.cover = cover;
        self.site_running = site;
        self.frame = frame;
        if let Some(flow) = &mut self.environments.get_mut(promise.environment).flow {
            flow.promises_running -= 1;
        }
        self.running.remove(&key);
        let mut value = value?;
        if let Some(before) = self.forced_before.get(&key) {
            value = self.domain.join(before, &value);
        }
        if !self
            .forced_before
            .get(&key)
            .is_some_and(|before| before.is_same_as(&value))
        {
            self.forced_before.insert(key.clone(), value.clone());
            self.changed = true;
        }
        self.log.push(Logged::Promise(key.clone()));
        self.forced.insert(
            key,
            Forced {
                value: value.clone(),
                leaves_elsewhere,
                names_outside_classes: self.outside_classes_named != named,
            },
        );
        Ok(value)
    }

    fn found_since(&self, mark: usize) -> bool {
        self.log
            .iter()
            .skip(mark)
            .any(|entry| matches!(entry, Logged::Finding(..)))
    }

    fn withdraw_doubts(&mut self, mark: usize) {
        self.withdraw(
            mark,
            |finding| !matches!(finding, Finding::Effect(effect) if effect != "warning"),
        );
    }

    fn withdraw_findings(&mut self, mark: usize) {
        self.withdraw(mark, |_| true);
    }

    fn withdraw(&mut self, mark: usize, is_withdrawn: impl Fn(&Finding) -> bool) {
        let kept = self.log.len().min(mark);
        for entry in self.log.split_off(kept) {
            match entry {
                Logged::Finding(finding, span) if is_withdrawn(&finding) => {
                    self.found.remove(&(finding, span.as_ref().map(span_key)));
                }
                entry => self.log.push(entry),
            }
        }
    }

    fn forget_failed_branch(&mut self, mark: usize) {
        for entry in self.log.split_off(mark) {
            match entry {
                Logged::Promise(key) => {
                    self.forced.remove(&key);
                }
                Logged::Frame(frame) => {
                    if !self.frames[frame.0].is_active {
                        self.frames[frame.0].pass = 0;
                    }
                }
                Logged::Finding(finding, span) => {
                    let key = (finding, span.as_ref().map(span_key));
                    if !self
                        .found
                        .get(&key)
                        .is_some_and(|reported| reported.survives_errors)
                    {
                        self.found.remove(&key);
                    }
                }
            }
        }
    }
}
