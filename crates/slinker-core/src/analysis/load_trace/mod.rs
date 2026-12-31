mod base;
mod call;
mod dispatch;
mod environment;
mod evaluate;
mod internal;
mod stored;
mod value;

use super::state::AnalyzerState;
use crate::package::{
    Atom, BindingName, ClassName, EnvironmentLabel, ObjectImage, PackageId,
    PrivateEnvironmentImage,
};
use crate::package::PackageProvider;
use crate::syntax::code::Code;
use crate::syntax::{SourceId, SourceKey, Sources, Span};
use call::{Frame, FrameKey};
use environment::{Argument, EnvironmentId, Environments, FrameId, Promise};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use value::{Closure, DispatchClasses, Owner, Part, Value};

const TRACED_CALLS: usize = 2_500;
const TRACED_STEPS: usize = 4_000_000;
const PASSES: usize = 40;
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
    TooLong { route: Vec<Atom> },
    Restart,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Finding {
    Effect(Atom),
    UnknownFunction(Atom),
    UnknownCode(Atom),
    Contradiction(Atom),
    TooLong,
}

#[derive(Clone, Debug)]
pub(super) struct TracedFinding {
    pub(super) finding: Finding,
    pub(super) package: PackageId,
    pub(super) key: SourceKey,
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) route: Vec<Atom>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct LoadTrace {
    pub(super) findings: Vec<TracedFinding>,
    pub(super) called: BTreeSet<(Atom, Atom)>,
}

struct Reported {
    hook: Option<PackageId>,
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
    hook: Option<PackageId>,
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
    options: BTreeMap<Atom, Value>,
    any_option_may_be_set: bool,
    frames: Vec<Frame>,
    frame_at: HashMap<FrameKey, FrameId>,
    frame: Option<FrameId>,
    site_running: Option<Span>,
    running: HashSet<PromiseKey>,
    forced: HashMap<PromiseKey, (Value, bool)>,
    forced_before: HashMap<PromiseKey, Value>,
    found: BTreeMap<(Finding, Option<SpanKey>), Reported>,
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
        idempotent: HashSet<(PackageId, BindingName)>,
    ) -> crate::Result<LoadTrace> {
        std::thread::scope(|scope| {
            std::thread::Builder::new()
                .stack_size(STACK_BYTES)
                .spawn_scoped(scope, || self.trace_on_this_thread(hooks, &idempotent))
                .map_err(|error| {
                    crate::Error::Analysis(format!("failed to start the load trace: {error}"))
                })?
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        })
    }

    fn trace_on_this_thread(
        &self,
        hooks: &[PackageId],
        idempotent: &HashSet<(PackageId, BindingName)>,
    ) -> crate::Result<LoadTrace> {
        let mut classes = BTreeSet::new();
        let mut packages = BTreeSet::new();
        loop {
            let mut tracer = Tracer::new(self, hooks, idempotent.clone(), classes, packages)?;
            match tracer.settle_hooks(hooks) {
                Ok(()) => return Ok(tracer.finish(None)),
                Err(Stop::Failed(error)) => return Err(error),
                Err(Stop::TooLong { route }) => return Ok(tracer.finish(Some(route))),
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
            hook: None,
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
        })
    }

    fn settle_hooks(&mut self, hooks: &[PackageId]) -> Traced<()> {
        for _ in 0..PASSES {
            self.pass += 1;
            self.changed = false;
            self.environments.changed = false;
            self.forced.clear();
            self.found.clear();
            self.log.clear();
            self.steps = 0;
            for package in hooks {
                self.run_hook(*package)?;
            }
            if !self.changed && !self.environments.changed {
                return Ok(());
            }
        }
        Err(Stop::TooLong {
            route: Vec::new(),
        })
    }

    fn run_hook(&mut self, package: PackageId) -> Traced<()> {
        let owner = Owner::Package(package);
        self.frame = None;
        self.hook = Some(package);
        let global = self.global();
        let name = self.package_name(owner);
        self.call_value(
            &Part::Installed(owner, ".onLoad".into()).into(),
            vec![
                Argument::known(Value::plain()),
                Argument::known(Value::string(name)),
            ],
            global,
            &call::Site::hook(package),
        )?;
        Ok(())
    }

    fn finish(self, too_long: Option<Vec<Atom>>) -> LoadTrace {
        let hook = self.hook;
        let mut findings = Vec::new();
        for ((finding, span), reported) in &self.found {
            let written = span.and_then(|(source, start, end)| match self.origins[source].0 {
                Owner::Package(package) => Some((
                    package,
                    self.sources.origin(&SourceId(source)).key.clone(),
                    start,
                    end,
                )),
                Owner::Base => None,
            });
            let hook = || Some((reported.hook?, SourceKey::Binding(".onLoad".into()), 0, 0));
            let Some((package, key, start, end)) = written.or_else(hook) else {
                continue;
            };
            findings.push(TracedFinding {
                finding: finding.clone(),
                package,
                key,
                start,
                end,
                route: reported.route.clone(),
            });
        }
        if let (Some(route), Some(package)) = (too_long, hook) {
            findings.push(TracedFinding {
                finding: Finding::TooLong,
                package,
                key: SourceKey::Binding(".onLoad".into()),
                start: 0,
                end: 0,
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

    fn record(&mut self, finding: Finding) {
        let span = self.linked_site();
        let key = (finding.clone(), span.as_ref().map(span_key));
        let survives_errors = self.cleanups > 0;
        if let Some(known) = self.found.get_mut(&key) {
            known.survives_errors |= survives_errors;
            return;
        }
        let route = self.route();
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
            Value::plain()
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
        if let Some((value, leaves_elsewhere)) = self.forced.get(&key) {
            self.exits_elsewhere += usize::from(*leaves_elsewhere);
            return Ok(value.clone());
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
        self.forced.insert(key, (value.clone(), leaves_elsewhere));
        Ok(value)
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
