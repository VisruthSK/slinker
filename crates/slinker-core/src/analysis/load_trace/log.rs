use super::environment::{FrameId, Slot};
use super::{Finding, LoadTrace, TracedFinding, Tracer, Written};
use crate::package::{Atom, PackageId, PackageProvider};
use crate::syntax::{SourceId, Span};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

type SpanKey = (usize, usize, usize);

fn span_key(span: &Span) -> SpanKey {
    (span.source.0, span.start, span.end)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) struct EvaluationId(pub(super) usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) enum Given {
    Evaluated(EvaluationId),
    PassedOn(Slot),
}

#[derive(Clone, Debug)]
enum What {
    Found {
        finding: Finding,
        site: Option<Span>,
        is_unlisted: bool,
    },
    NotFollowed(Finding),
    Called {
        frame: FrameId,
        site: Option<Span>,
        given: Vec<Option<Given>>,
    },
    Evaluated(EvaluationId),
    Used {
        frame: FrameId,
        position: usize,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Kept {
    Everything,
    Effects,
    Nothing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Outcome {
    MayFinish,
    Fails,
    RunsRegardless,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct Mode {
    is_caught: bool,
    outcome: Outcome,
    kept: Kept,
}

impl Mode {
    const START: Self = Self {
        is_caught: false,
        outcome: Outcome::MayFinish,
        kept: Kept::Everything,
    };

    fn index(self) -> Option<u32> {
        let kept = match self.kept {
            Kept::Everything => 0,
            Kept::Effects => 1,
            Kept::Nothing => return None,
        };
        let outcome = match self.outcome {
            Outcome::MayFinish => 0,
            Outcome::Fails => 1,
            Outcome::RunsRegardless => 2,
        };
        Some(u32::from(self.is_caught) + 2 * kept + 4 * outcome)
    }

    fn all() -> impl Iterator<Item = Self> {
        [false, true].into_iter().flat_map(|is_caught| {
            [Kept::Everything, Kept::Effects]
                .into_iter()
                .flat_map(move |kept| {
                    [Outcome::MayFinish, Outcome::Fails, Outcome::RunsRegardless].map(|outcome| {
                        Self {
                            is_caught,
                            outcome,
                            kept,
                        }
                    })
                })
        })
    }

    fn and(self, other: Self) -> Self {
        Self {
            is_caught: self.is_caught || other.is_caught,
            outcome: self.outcome.max(other.outcome),
            kept: self.kept.max(other.kept),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Summary(u16);

impl Summary {
    const NOT_FOLLOWED: u16 = 1 << 15;

    fn finds_in(self, mode: Mode) -> bool {
        mode.index().is_some_and(|index| self.0 & (1 << index) != 0)
    }

    fn leaves_something_out(self) -> bool {
        self.0 & Self::NOT_FOLLOWED != 0
    }

    pub(super) fn or(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

#[derive(Clone, Debug)]
pub(super) struct Entry {
    what: What,
    always_fails: bool,
    is_caught: bool,
    cleans_up: bool,
    kept: Kept,
}

impl Entry {
    fn mode_within(&self, outer: Mode) -> Mode {
        let outcome = if self.cleans_up {
            Outcome::RunsRegardless
        } else if self.always_fails && !outer.is_caught {
            Outcome::Fails
        } else {
            Outcome::MayFinish
        };
        Mode {
            is_caught: outer.is_caught || self.is_caught,
            outcome: outer.outcome.max(outcome),
            kept: outer.kept.max(self.kept),
        }
    }
}

fn counts(finding: &Finding, mode: Mode) -> bool {
    mode.outcome != Outcome::Fails
        && match mode.kept {
            Kept::Everything => true,
            Kept::Effects => match finding {
                Finding::Effect(effect) => effect != "warning",
                _ => false,
            },
            Kept::Nothing => false,
        }
}

impl<P: PackageProvider> Tracer<'_, P> {
    fn log(&mut self, what: What) {
        self.log.push(Entry {
            what,
            always_fails: false,
            is_caught: self.handlers > 0,
            cleans_up: self.cleanups > 0,
            kept: Kept::Everything,
        });
        self.notice_findings(self.log.len() - 1);
    }

    pub(super) fn notice_findings(&mut self, mark: usize) {
        if self
            .attempt
            .is_some_and(|attempt| attempt.doubts == 0 && !attempt.is_unclean)
            && self.found_since(mark)
            && let Some(attempt) = &mut self.attempt
        {
            attempt.is_unclean = true;
        }
    }

    pub(super) fn log_finding(&mut self, finding: Finding, is_unlisted: bool) {
        let site = match finding {
            Finding::UnprovenLibrary(_) => None,
            _ => self.site_running.clone(),
        };
        self.log(What::Found {
            finding,
            site,
            is_unlisted,
        });
    }

    pub(super) fn log_not_followed(&mut self, finding: Finding) {
        self.log(What::NotFollowed(finding));
    }

    pub(super) fn log_call(
        &mut self,
        frame: FrameId,
        site: Option<Span>,
        given: Vec<Option<Given>>,
    ) {
        self.log(What::Called { frame, site, given });
    }

    pub(super) fn log_evaluation(&mut self, evaluation: EvaluationId) {
        self.log(What::Evaluated(evaluation));
    }

    pub(super) fn log_use(&mut self, frame: FrameId, position: usize) {
        self.log(What::Used { frame, position });
    }

    pub(super) fn mark_failed(&mut self, mark: usize) {
        for entry in &mut self.log[mark..] {
            entry.always_fails = true;
        }
    }

    pub(super) fn withdraw_doubts(&mut self, mark: usize) {
        for entry in &mut self.log[mark..] {
            entry.kept = entry.kept.max(Kept::Effects);
        }
    }

    pub(super) fn withdraw_findings(&mut self, mark: usize) {
        for entry in &mut self.log[mark..] {
            entry.kept = Kept::Nothing;
        }
    }

    pub(super) fn found_since(&self, mark: usize) -> bool {
        self.log[mark..]
            .iter()
            .any(|entry| self.finds(entry, Mode::START))
    }

    fn finds(&self, entry: &Entry, outer: Mode) -> bool {
        let mode = entry.mode_within(outer);
        match &entry.what {
            What::Found { finding, .. } => counts(finding, mode),
            What::NotFollowed(_) => false,
            _ => self.summary_of(&entry.what).finds_in(mode),
        }
    }

    fn summary_of(&self, what: &What) -> Summary {
        match what {
            What::Found { .. } => Summary::default(),
            What::NotFollowed(_) => Summary(Summary::NOT_FOLLOWED),
            What::Called { frame, .. } => self.frames[frame.0].summary,
            What::Evaluated(evaluation) => self.evaluations[evaluation.0].summary,
            What::Used { frame, position } => self.frames[frame.0]
                .given
                .get(*position)
                .copied()
                .unwrap_or_default(),
        }
    }

    pub(super) fn summary_of_given(&self, given: Given) -> Summary {
        match given {
            Given::Evaluated(evaluation) => self.evaluations[evaluation.0].summary,
            Given::PassedOn(slot) => self.summary_of(&What::Used {
                frame: slot.frame,
                position: slot.position,
            }),
        }
    }

    pub(super) fn summarize(&self, log: &[Entry]) -> Summary {
        let mut summary = Summary::default();
        for mode in Mode::all() {
            if let Some(index) = mode.index()
                && log.iter().any(|entry| self.finds(entry, mode))
            {
                summary.0 |= 1 << index;
            }
        }
        if log
            .iter()
            .any(|entry| self.summary_of(&entry.what).leaves_something_out())
        {
            summary.0 |= Summary::NOT_FOLLOWED;
        }
        summary
    }

    pub(super) fn finish(&self) -> LoadTrace {
        if let Some(path) = std::env::var_os("SLINKER_DBG")
            && self.frames.len() < 500
        {
            use std::io::Write as _;
            let mut out = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .unwrap();
            for frame in &self.frames {
                let text = format!("{} = {:?} ;; {:?}", frame.label, frame.returned, frame.log);
                writeln!(out, "FRAME {}", text.chars().take(1500).collect::<String>()).unwrap();
            }
        }
        let mut walk = Walk::new(self, Sought::Findings);
        walk.every_hook();
        let mut findings = walk.findings();
        if findings.is_empty() {
            let mut walk = Walk::new(self, Sought::NotFollowed);
            walk.every_hook();
            findings = walk.findings();
            findings.truncate(1);
        }
        LoadTrace {
            findings,
            called: self.called(),
            distinct_inputs: self.frames.len(),
            runs: self.runs,
        }
    }

    fn called(&self) -> BTreeSet<(Atom, Atom)> {
        let mut called = BTreeSet::new();
        let mut frames = HashSet::new();
        let mut evaluations = HashSet::new();
        let mut unread = self
            .hook_logs
            .iter()
            .map(|(_, log)| log.as_slice())
            .collect::<Vec<_>>();
        while let Some(log) = unread.pop() {
            for entry in log {
                match &entry.what {
                    What::Called { frame, given, .. } => {
                        if frames.insert(*frame) {
                            let frame = &self.frames[frame.0];
                            called.insert((self.package_name(frame.owner), frame.label.clone()));
                            unread.push(&frame.log);
                        }
                        for given in given.iter().flatten() {
                            if let Given::Evaluated(evaluation) = given
                                && evaluations.insert(*evaluation)
                            {
                                unread.push(&self.evaluations[evaluation.0].log);
                            }
                        }
                    }
                    What::Evaluated(evaluation) => {
                        if evaluations.insert(*evaluation) {
                            unread.push(&self.evaluations[evaluation.0].log);
                        }
                    }
                    What::Found { .. } | What::NotFollowed(_) | What::Used { .. } => {}
                }
            }
        }
        called
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sought {
    Findings,
    NotFollowed,
}

#[derive(Debug)]
struct Context {
    hook: PackageId,
    route: Vec<Atom>,
    site: Option<Span>,
    platform_from: Option<usize>,
    is_linked: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Node {
    Frame(FrameId),
    Evaluation(EvaluationId),
}

type Seen = (Node, Mode, Option<SpanKey>, Option<Atom>);

#[derive(Clone)]
struct Supplied {
    given: Given,
    mode: Mode,
    context: Arc<Context>,
}

struct Walk<'t, 'a, P: PackageProvider> {
    tracer: &'t Tracer<'a, P>,
    sought: Sought,
    seen: HashSet<Seen>,
    pending: Vec<(Node, Mode, Arc<Context>)>,
    supplied: HashMap<(FrameId, usize), Vec<Supplied>>,
    used: HashMap<(FrameId, usize), BTreeSet<Mode>>,
    found: BTreeMap<(Finding, Option<SpanKey>), (PackageId, Vec<Atom>)>,
}

impl<'t, 'a, P: PackageProvider> Walk<'t, 'a, P> {
    fn new(tracer: &'t Tracer<'a, P>, sought: Sought) -> Self {
        Self {
            tracer,
            sought,
            seen: HashSet::new(),
            pending: Vec::new(),
            supplied: HashMap::new(),
            used: HashMap::new(),
            found: BTreeMap::new(),
        }
    }

    fn every_hook(&mut self) {
        let tracer = self.tracer;
        for (hook, log) in &tracer.hook_logs {
            let context = Arc::new(Context {
                hook: *hook,
                route: Vec::new(),
                site: None,
                platform_from: None,
                is_linked: false,
            });
            self.read(log, Mode::START, &context);
            while let Some((node, mode, context)) = self.pending.pop() {
                let log = match node {
                    Node::Frame(frame) => &tracer.frames[frame.0].log,
                    Node::Evaluation(evaluation) => &tracer.evaluations[evaluation.0].log,
                };
                self.read(log, mode, &context);
            }
        }
    }

    fn is_sought(&self, summary: Summary, mode: Mode) -> bool {
        match self.sought {
            Sought::Findings => summary.finds_in(mode),
            Sought::NotFollowed => summary.leaves_something_out(),
        }
    }

    fn visit(&mut self, node: Node, mode: Mode, context: &Arc<Context>) {
        let summary = match node {
            Node::Frame(frame) => self.tracer.frames[frame.0].summary,
            Node::Evaluation(evaluation) => self.tracer.evaluations[evaluation.0].summary,
        };
        if !self.is_sought(summary, mode) {
            return;
        }
        let site = if context.is_linked {
            None
        } else {
            context.site.as_ref().map(span_key)
        };
        let platform = context
            .platform_from
            .map(|position| context.route[position].clone());
        if self.seen.insert((node, mode, site, platform)) {
            self.pending.push((node, mode, Arc::clone(context)));
        }
    }

    fn read(&mut self, log: &[Entry], outer: Mode, context: &Arc<Context>) {
        for entry in log.iter().rev() {
            let mode = entry.mode_within(outer);
            match &entry.what {
                What::Found {
                    finding,
                    site,
                    is_unlisted,
                } => {
                    if self.sought == Sought::Findings && counts(finding, mode) {
                        self.find(finding, *is_unlisted, site.as_ref(), context);
                    }
                }
                What::NotFollowed(finding) => {
                    if self.sought == Sought::NotFollowed {
                        self.found
                            .entry((finding.clone(), None))
                            .or_insert_with(|| (context.hook, context.route.clone()));
                    }
                }
                What::Called { frame, site, given } => {
                    let called = self.context_of(*frame, site.as_ref(), context);
                    self.visit(Node::Frame(*frame), mode, &called);
                    for (position, given) in given.iter().enumerate() {
                        if let Some(given) = given {
                            self.supply((*frame, position), *given, mode, context);
                        }
                    }
                }
                What::Evaluated(evaluation) => {
                    self.visit(Node::Evaluation(*evaluation), mode, context);
                }
                What::Used { frame, position } => self.use_given((*frame, *position), mode),
            }
        }
    }

    fn supply(&mut self, slot: (FrameId, usize), given: Given, mode: Mode, context: &Arc<Context>) {
        if !self.is_sought_somehow(self.tracer.summary_of_given(given)) {
            return;
        }
        let supplied = self.supplied.entry(slot).or_default();
        let is_known = supplied.iter().any(|known| {
            known.given == given && known.mode == mode && Arc::ptr_eq(&known.context, context)
        });
        if is_known {
            return;
        }
        let new = Supplied {
            given,
            mode,
            context: Arc::clone(context),
        };
        supplied.push(new.clone());
        for used in self.used.get(&slot).cloned().unwrap_or_default() {
            self.evaluate(&new, used);
        }
    }

    fn is_sought_somehow(&self, summary: Summary) -> bool {
        match self.sought {
            Sought::Findings => Mode::all().any(|mode| summary.finds_in(mode)),
            Sought::NotFollowed => summary.leaves_something_out(),
        }
    }

    fn use_given(&mut self, slot: (FrameId, usize), mode: Mode) {
        if !self.used.entry(slot).or_default().insert(mode) {
            return;
        }
        for supplied in self.supplied.get(&slot).cloned().unwrap_or_default() {
            self.evaluate(&supplied, mode);
        }
    }

    fn evaluate(&mut self, supplied: &Supplied, used: Mode) {
        let mode = supplied.mode.and(used);
        match supplied.given {
            Given::Evaluated(evaluation) => {
                self.visit(Node::Evaluation(evaluation), mode, &supplied.context);
            }
            Given::PassedOn(slot) => self.use_given((slot.frame, slot.position), mode),
        }
    }

    fn linked(&self, span: Option<&Span>) -> Option<Span> {
        span.filter(|span| self.tracer.is_linked(self.tracer.origins[span.source.0].0))
            .cloned()
    }

    fn context_of(
        &self,
        frame: FrameId,
        called_at: Option<&Span>,
        from: &Arc<Context>,
    ) -> Arc<Context> {
        let frame = &self.tracer.frames[frame.0];
        let mut route = from.route.clone();
        route.push(frame.label.clone());
        let platform_from = self
            .tracer
            .is_platform(frame.owner)
            .then(|| from.platform_from.unwrap_or(route.len() - 1));
        Arc::new(Context {
            hook: from.hook,
            route,
            site: self.linked(called_at).or_else(|| from.site.clone()),
            platform_from,
            is_linked: self.tracer.is_linked(frame.owner),
        })
    }

    fn find(
        &mut self,
        finding: &Finding,
        is_unlisted: bool,
        site: Option<&Span>,
        context: &Arc<Context>,
    ) {
        let span = match finding {
            Finding::UnprovenLibrary(_) => None,
            _ => self.linked(site).or_else(|| context.site.clone()),
        };
        let mut route = context.route.clone();
        let finding = match (finding, context.platform_from) {
            (Finding::UnknownFunction(_) | Finding::UnknownCode(_), Some(position)) => {
                let called = match &span {
                    Some(span) => self.tracer.text_of_call(span),
                    None => route[position].clone(),
                };
                route.truncate(position);
                Finding::UnknownFunction(called)
            }
            (Finding::Effect(_), Some(position)) if is_unlisted => {
                Finding::Effect(route[position].clone())
            }
            (finding, _) => finding.clone(),
        };
        self.found
            .entry((finding, span.as_ref().map(span_key)))
            .or_insert_with(|| (context.hook, route));
    }

    fn findings(self) -> Vec<TracedFinding> {
        self.found
            .into_iter()
            .map(|((finding, span), (hook, route))| TracedFinding {
                finding,
                hook,
                written: span.and_then(|(source, start, end)| {
                    let super::value::Owner::Package(package) = self.tracer.origins[source].0
                    else {
                        return None;
                    };
                    let source = self.tracer.sources.get(&SourceId(source))?;
                    Some(Written {
                        package,
                        key: source.origin.key.clone(),
                        text: Arc::clone(&source.text),
                        start,
                        end,
                    })
                }),
                route,
            })
            .collect()
    }
}
