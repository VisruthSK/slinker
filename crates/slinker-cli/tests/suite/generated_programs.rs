use crate::common::{
    LinkedFixture, discover_r_home, install_packages, on_analysis_stack, session_options, tree,
};
use proptest::collection::{btree_map, vec};
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestError, TestRng, TestRunner};
use slinker_core::verify::{DEFAULT_TIME_LIMIT, VerifyError, verify};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};

const FIXED_CASES: u32 = 2;
const ORDINARY: f64 = 0.0;
const MIXED: f64 = 1.0 / 3.0;
const REPLACING: f64 = 1.0;
const SHRINKING_STEPS: u32 = 60;
const PLANTED_SHRINKING_STEPS: u32 = 25;

#[derive(Clone, Debug)]
enum Expression {
    Number(i8),
    Text,
    First,
    Second,
    Start,
    Count,
    Add(Box<Expression>, Box<Expression>),
    Pair(Box<Expression>, Box<Expression>),
    Call(Reference, Box<Expression>),
    Shadowed(Reference, Box<Expression>),
    Computed(Reference, Box<Expression>),
    Captured(Box<Expression>, Box<Expression>),
    Describe(Class, Box<Expression>),
    Signal(Signal, Box<Expression>),
    Inlined(Inlined, Box<Expression>),
    Idiom(Idiom, Box<Expression>, Box<Expression>),
}

#[derive(Clone, Copy, Debug)]
enum Idiom {
    AssignOutward,
    PrivateTally,
    OnExit,
    Switch,
    SwitchFallsThrough,
    Missing,
    MatchArgument,
    StoredFunction,
    StoredByName,
    ErrorThenFinally,
    ReplacePart,
    ReplaceNestedPart,
    Print,
    Format,
}

#[derive(Clone, Copy, Debug)]
struct Reference {
    function: u8,
    qualified: bool,
}

#[derive(Clone, Copy, Debug)]
enum Class {
    None,
    Dot,
    DashDot,
}

#[derive(Clone, Copy, Debug)]
enum Signal {
    Message,
    Warning,
    Output,
    Error,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Inlined {
    Sum,
    Length,
    Combine,
    Pi,
    True,
}

#[derive(Clone, Copy, Debug)]
enum Replacement {
    SameKind,
    Number,
}

#[derive(Clone, Debug)]
struct Function {
    default: Expression,
    body: Expression,
}

#[derive(Clone, Debug)]
struct Package {
    functions: Vec<Function>,
    start: Expression,
    replaced: BTreeMap<Inlined, Replacement>,
}

#[derive(Clone, Debug)]
struct Program {
    linked: Package,
    root: Package,
    load_hook: bool,
    invocations: Vec<(u8, Argument)>,
}

#[derive(Clone, Copy, Debug)]
enum Argument {
    Number(i8),
    Vector,
    Null,
}

fn reference() -> impl Strategy<Value = Reference> {
    (any::<u8>(), any::<bool>()).prop_map(|(function, qualified)| Reference {
        function,
        qualified,
    })
}

fn inlined() -> impl Strategy<Value = Inlined> {
    prop_oneof![
        Just(Inlined::Sum),
        Just(Inlined::Length),
        Just(Inlined::Combine),
        Just(Inlined::Pi),
        Just(Inlined::True)
    ]
}

fn idiom() -> impl Strategy<Value = Idiom> {
    proptest::sample::select(vec![
        Idiom::AssignOutward,
        Idiom::PrivateTally,
        Idiom::OnExit,
        Idiom::Switch,
        Idiom::SwitchFallsThrough,
        Idiom::Missing,
        Idiom::MatchArgument,
        Idiom::StoredFunction,
        Idiom::StoredByName,
        Idiom::ErrorThenFinally,
        Idiom::ReplacePart,
        Idiom::ReplaceNestedPart,
        Idiom::Print,
        Idiom::Format,
    ])
}

fn expression() -> impl Strategy<Value = Expression> {
    let leaf = prop_oneof![
        2 => Just(Expression::First),
        1 => (0..9_i8).prop_map(Expression::Number),
        1 => Just(Expression::Text),
        1 => Just(Expression::Second),
        1 => Just(Expression::Start),
        4 => Just(Expression::Count),
    ];
    leaf.prop_recursive(3, 10, 2, |inner| {
        let one = inner.prop_map(Box::new).boxed();
        let class = prop_oneof![Just(Class::None), Just(Class::Dot), Just(Class::DashDot)];
        let signal = prop_oneof![
            Just(Signal::Message),
            Just(Signal::Warning),
            Just(Signal::Output),
            Just(Signal::Error)
        ];
        prop_oneof![
            4 => (reference(), one.clone()).prop_map(|(to, with)| Expression::Call(to, with)),
            1 => (reference(), one.clone()).prop_map(|(to, with)| Expression::Shadowed(to, with)),
            1 => (reference(), one.clone()).prop_map(|(to, with)| Expression::Computed(to, with)),
            1 => (one.clone(), one.clone()).prop_map(|(left, right)| Expression::Add(left, right)),
            1 => (one.clone(), one.clone()).prop_map(|(left, right)| Expression::Pair(left, right)),
            1 => (one.clone(), one.clone()).prop_map(|(kept, with)| Expression::Captured(kept, with)),
            2 => (class, one.clone()).prop_map(|(class, value)| Expression::Describe(class, value)),
            1 => (signal, one.clone()).prop_map(|(signal, value)| Expression::Signal(signal, value)),
            3 => (inlined(), one.clone()).prop_map(|(name, with)| Expression::Inlined(name, with)),
            6 => (idiom(), one.clone(), one).prop_map(|(idiom, left, right)| Expression::Idiom(idiom, left, right)),
        ]
    })
}

fn package() -> impl Strategy<Value = Package> {
    let function =
        (expression(), expression()).prop_map(|(default, body)| Function { default, body });
    let replacement = prop_oneof![
        3 => Just(Replacement::SameKind),
        1 => Just(Replacement::Number)
    ];
    (
        vec(function, 1..4),
        expression(),
        btree_map(inlined(), replacement, 1..4),
    )
        .prop_map(|(functions, start, replaced)| Package {
            functions,
            start,
            replaced,
        })
}

fn program(replacing: f64) -> impl Strategy<Value = Program> {
    let argument = prop_oneof![
        (0..9_i8).prop_map(Argument::Number),
        Just(Argument::Vector),
        Just(Argument::Null)
    ];
    (
        vec((any::<u8>(), argument), 1..5),
        any::<bool>(),
        package(),
        package(),
        proptest::bool::weighted(replacing),
    )
        .prop_map(|(invocations, load_hook, mut root, mut linked, replaces)| {
            if !replaces {
                root.replaced.clear();
                linked.replaced.clear();
            }
            Program {
                linked,
                root,
                load_hook,
                invocations,
            }
        })
}

#[derive(Clone, Copy)]
struct Scope<'a> {
    own: &'a str,
    earlier: usize,
    linked: usize,
}

impl Scope<'_> {
    fn name(self, reference: Reference) -> Option<(String, String)> {
        let available = self.earlier + self.linked;
        let position = usize::from(reference.function).checked_rem(available)?;
        Some(if position < self.linked {
            let name = format!("linked{position}");
            let called = if reference.qualified {
                format!("linkdep::{name}")
            } else {
                name.clone()
            };
            (name, called)
        } else {
            let name = format!("{}{}", self.own, position - self.linked);
            (name.clone(), name)
        })
    }
}

impl Idiom {
    fn render(self, own: &str, left: &str, right: &str) -> String {
        match self {
            Self::AssignOutward => format!(
                "(function() {{ kept <- {left}; change <- function(new) kept <<- list(kept, new); change({right}); kept }})()"
            ),
            Self::PrivateTally => format!("list({own}_tally({left}), {own}_tally({right}))"),
            Self::OnExit => format!(
                "(function() {{ on.exit(cat(\"left\", bump(), \"\\n\")); on.exit(state_note({right}), add = TRUE); {left} }})()"
            ),
            Self::Switch => format!(
                "(function(value) switch(class(value)[[1L]], numeric = {left}, list = {right}, \"other\"))({right})"
            ),
            Self::SwitchFallsThrough => {
                format!("switch(\"first\", first = , second = {left}, {right})")
            }
            Self::Missing => format!(
                "(function(given, other) {{ inner <- function(passed) missing(passed); if (missing(given)) list(inner(given), {left}) else other }})(other = {right})"
            ),
            Self::MatchArgument => format!(
                "(function(kind = c(\"left\", \"right\")) {{ kind <- match.arg(kind); list(kind, {left}, {right}) }})()"
            ),
            Self::StoredFunction => format!("{own}_table$keep({left}, {right})"),
            Self::StoredByName => format!("{own}_table[[\"apply\"]]({left})"),
            Self::ErrorThenFinally => format!(
                "tryCatch({{ {left}; stop(\"inside\") }}, error = function(error) list(conditionMessage(error), {right}), finally = cat(\"finally\", bump(), \"\\n\"))"
            ),
            Self::ReplacePart => format!(
                "(function(held) {{ part(held) <- {left}; part(held, \"other\") <- {right}; held }})(list())"
            ),
            Self::ReplaceNestedPart => format!(
                "(function(held) {{ part(held$inner) <- {left}; names(held)[[1L]] <- \"renamed\"; held }})(list(inner = list(1)))"
            ),
            Self::Print => {
                format!("print(structure(list({left}, {right}), class = c(\"shown\", \"listed\")))")
            }
            Self::Format => format!("format(structure(list({left}), class = \"shown\"))"),
        }
    }
}

fn render(expression: &Expression, scope: Scope<'_>) -> String {
    let text = |inner: &Expression| render(inner, scope);
    match expression {
        Expression::Number(value) => value.to_string(),
        Expression::Text => "\"text\"".into(),
        Expression::First => "x".into(),
        Expression::Second => "y".into(),
        Expression::Start => "start".into(),
        Expression::Count => "bump()".into(),
        Expression::Add(left, right) => format!("({} + {})", text(left), text(right)),
        Expression::Pair(left, right) => {
            format!("list(left = {}, right = {})", text(left), text(right))
        }
        Expression::Call(to, with) => match scope.name(*to) {
            Some((_, called)) => format!("{called}({})", text(with)),
            None => text(with),
        },
        Expression::Shadowed(to, with) => match scope.name(*to) {
            Some((name, _)) => format!(
                "(function(value) {{ {name} <- 7; {name}(value) + {name} }})({})",
                text(with)
            ),
            None => text(with),
        },
        Expression::Computed(to, with) => match scope.name(*to) {
            Some((name, _)) => format!("do.call({name}, list({}))", text(with)),
            None => text(with),
        },
        Expression::Captured(kept, with) => format!(
            "(function(kept) function(value) list(kept, value))({})({})",
            text(kept),
            text(with)
        ),
        Expression::Describe(class, value) => {
            let class = match class {
                Class::None => return format!("describe({})", text(value)),
                Class::Dot => "\"dot\"",
                Class::DashDot => "c(\"dash\", \"dot\")",
            };
            format!(
                "describe(structure(list({}), class = {class}))",
                text(value)
            )
        }
        Expression::Signal(signal, value) => {
            let signal = match signal {
                Signal::Message => "message(\"noted\")",
                Signal::Warning => "warning(\"careful\", call. = FALSE)",
                Signal::Output => "cat(\"printed\\n\")",
                Signal::Error => "stop(\"failed\", call. = FALSE)",
            };
            format!("{{ {signal}; {} }}", text(value))
        }
        Expression::Inlined(name, with) => {
            if name.is_function() {
                format!("{}({})", name.name(), text(with))
            } else {
                format!("list({}, {})", name.name(), text(with))
            }
        }
        Expression::Idiom(idiom, left, right) => idiom.render(scope.own, &text(left), &text(right)),
    }
}

impl Inlined {
    fn name(self) -> &'static str {
        match self {
            Self::Sum => "sum",
            Self::Length => "length",
            Self::Combine => "c",
            Self::Pi => "pi",
            Self::True => "T",
        }
    }

    fn is_function(self) -> bool {
        match self {
            Self::Sum | Self::Length | Self::Combine => true,
            Self::Pi | Self::True => false,
        }
    }
}

impl Package {
    fn shared_replacements(&self) -> impl Iterator<Item = &'static str> {
        self.replaced
            .iter()
            .filter(|(name, replacement)| {
                !name.is_function() || matches!(replacement, Replacement::SameKind)
            })
            .map(|(name, _)| name.name())
    }
}

fn render_package(package: &Package, own: &str, linked: usize) -> String {
    let mut code = format!(
        "{own}_tally <- local({{\n  seen <- 0\n  function(value) {{\n    seen <<- seen + 1\n    list(seen, value)\n  }}\n}})\n{own}_table <- list(\n  keep = function(left, right) list(\"{own}\", left, right),\n  apply = describe\n)\n"
    );
    for (name, replacement) in &package.replaced {
        let value = match replacement {
            Replacement::SameKind if name.is_function() => {
                format!("function(...) list(\"{own} {}\", ...)", name.name())
            }
            Replacement::SameKind => format!("\"{own} {}\"", name.name()),
            Replacement::Number => "5".into(),
        };
        writeln!(code, "{} <- {value}", name.name()).expect("write to a string");
    }
    for (position, function) in package.functions.iter().enumerate() {
        let scope = Scope {
            own,
            earlier: position,
            linked,
        };
        writeln!(
            code,
            "{own}{position} <- function(x, y = {}) {}",
            render(&function.default, scope),
            render(&function.body, scope)
        )
        .expect("write to a string");
    }
    let scope = Scope {
        own,
        earlier: package.functions.len(),
        linked,
    };
    writeln!(
        code,
        "start <- NULL\nstart <- (function(x, y) tryCatch(suppressWarnings(suppressMessages({})), error = conditionMessage))(1, 2)",
        render(&package.start, scope)
    )
    .expect("write to a string");
    code
}

const LINKED_CODE: &str = r#"state <- new.env()
state$count <- 0
bump <- function() {
  state$count <- state$count + 1
  state$count
}
count <- function() state$count
state_note <- function(value) {
  state$noted <- value
  invisible(value)
}
`part<-` <- function(object, name = "part", value) {
  object[[name]] <- list(value)
  object
}
print.shown <- function(x, ...) {
  cat("shown", length(unclass(x)), format(x), "\n")
  invisible(x)
}
format.shown <- function(x, ...) paste(state$count, class(x)[[1L]])
describe <- function(value) UseMethod("describe")
describe.default <- function(value) list("default", unclass(value))
describe.dot <- function(value) list("dot", unclass(value))
"#;

const ROOT_CODE: &str = r#"describe.dash <- function(value) list("dash", NextMethod())
peek <- function() linkdep::count()
"#;

const OBSERVE: &str = r#"library(linkroot)
observe <- function(code) {
  conditions <- character()
  note <- function(kind, restart) function(condition) {
    conditions <<- c(conditions, paste(kind, conditionMessage(condition)))
    invokeRestart(restart)
  }
  printed <- capture.output(
    result <- tryCatch(
      withVisible(withCallingHandlers(
        code,
        message = note("message", "muffleMessage"),
        warning = note("warning", "muffleWarning")
      )),
      error = function(error) list(error = conditionMessage(error))
    )
  )
  dput(list(result, printed, conditions, peek()))
}
"#;

const NO_DEFECT: &str = "";

const LOSE_LINKED_STATE: &str = r#"namespaces <- asNamespace("linkroot")$.slinker_runtime$namespaces
for (name in names(namespaces)) local({
  state <- namespaces[[name]]$state
  count <- state$count
  rm("count", envir = state)
  makeActiveBinding("count", function(value) count, state)
})
"#;

struct Rendered {
    linked: (String, String),
    root: (String, String),
    calls: String,
}

impl Program {
    fn render(&self) -> Rendered {
        let names = |own: &str, package: &Package| {
            (0..package.functions.len())
                .map(|position| format!("{own}{position}"))
                .collect::<Vec<_>>()
        };
        let linked = names("linked", &self.linked);
        let root = names("root", &self.root);
        let mut linked_code = format!("{LINKED_CODE}{}", render_package(&self.linked, "linked", 0));
        if self.load_hook {
            linked_code.push_str(".onLoad <- function(libname, pkgname) state$count <- 100\n");
        }
        let exported: Vec<_> = root.iter().chain(&linked).collect();
        let mut calls = OBSERVE.to_owned();
        for (function, argument) in &self.invocations {
            let function = exported[usize::from(*function) % exported.len()];
            let argument = match argument {
                Argument::Number(value) => value.to_string(),
                Argument::Vector => "c(a = 1, b = 2)".into(),
                Argument::Null => "NULL".into(),
            };
            for _ in 0..2 {
                writeln!(calls, "observe({function}({argument}))").expect("write to a string");
            }
        }
        let linked = linked.join(", ");
        let shared: String = self
            .linked
            .shared_replacements()
            .map(|name| format!(", {name}"))
            .collect();
        Rendered {
            linked: (
                format!(
                    "export({linked}, bump, count, describe, state_note, \"part<-\"{shared})\nS3method(print, shown)\nS3method(format, shown)\nS3method(describe, default)\nS3method(describe, dot)\n"
                ),
                linked_code,
            ),
            root: (
                format!(
                    "importFrom(linkdep, {linked}, bump, describe, state_note, \"part<-\"{shared})\nexport({}, {linked}, peek)\nS3method(describe, dash)\n",
                    root.join(", ")
                ),
                format!(
                    "{ROOT_CODE}{}",
                    render_package(&self.root, "root", self.linked.functions.len())
                ),
            ),
            calls,
        }
    }

    fn fixture(&self, defect: &str) -> LinkedFixture {
        let rendered = self.render();
        let fixture = LinkedFixture::new(
            (&rendered.linked.0, &rendered.linked.1),
            (&rendered.root.0, &rendered.root.1),
        );
        let tests = fixture.root().join("tests");
        fs::create_dir(&tests).expect("tests directory");
        fs::write(tests.join("calls.R"), format!("{defect}{}", rendered.calls)).expect("calls");
        fixture
    }

    fn describe(&self) -> String {
        let rendered = self.render();
        format!(
            "linkdep:\n{}\nlinkroot:\n{}\ncalls:\n{}",
            rendered.linked.1, rendered.root.1, rendered.calls
        )
    }

    fn size(&self) -> usize {
        self.describe().len()
    }

    fn save(&self, directory: &Path, defect: &str) {
        let fixture = self.fixture(defect);
        for (name, package) in [("linkdep", fixture.linked()), ("linkroot", fixture.root())] {
            for (path, bytes) in tree(package) {
                let path = directory.join(name).join(path);
                fs::create_dir_all(path.parent().expect("package directory")).expect("directory");
                fs::write(path, bytes).expect("save the program");
            }
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Outcome {
    Same,
    Blocked,
    Different(String),
    Invalid(String),
}

fn compare(program: &Program, defect: &str) -> Outcome {
    let fixture = program.fixture(defect);
    compare_packages(fixture.linked(), fixture.root())
}

fn compare_packages(linked: &Path, root: &Path) -> Outcome {
    let library = tempfile::tempdir().expect("library");
    install_packages(&discover_r_home(), &[linked], library.path());
    let options = session_options(vec![library.path().to_path_buf()]);
    match on_analysis_stack(|| verify(root, &options, discover_r_home(), DEFAULT_TIME_LIMIT)) {
        Ok(report) => report
            .states()
            .iter()
            .find_map(|state| {
                state
                    .difference
                    .as_ref()
                    .map(|_| Outcome::Different(state.state.to_string()))
            })
            .unwrap_or(Outcome::Same),
        Err(stopped) if stopped.error.blockers().is_some() => {
            println!("{stopped}");
            Outcome::Blocked
        }
        Err(stopped) => match stopped.error {
            VerifyError::Session(error) => Outcome::Different(format!("build failed: {error}")),
            error => Outcome::Invalid(error.to_string()),
        },
    }
}

#[derive(Debug, Default)]
struct Counts {
    generated: Cell<u32>,
    same: Cell<u32>,
    blocked: Cell<u32>,
}

struct Reduced {
    outcome: Outcome,
    first: Program,
    smallest: Program,
}

#[derive(Clone, Copy)]
struct Search {
    seed: u64,
    cases: u32,
    shrinking_steps: u32,
    replacing: f64,
}

fn explore(search: Search, judge: impl Fn(&Program) -> Outcome) -> (Counts, Option<Reduced>) {
    let mut bytes = [0; 32];
    bytes[..8].copy_from_slice(&search.seed.to_le_bytes());
    let config = Config {
        cases: search.cases,
        max_shrink_iters: search.shrinking_steps,
        failure_persistence: None,
        ..Config::default()
    };
    let rng = TestRng::from_seed(RngAlgorithm::ChaCha, &bytes);
    let counts = Counts::default();
    let failure: RefCell<Option<(Outcome, Program)>> = RefCell::default();
    let add = |count: &Cell<u32>| count.set(count.get() + 1);
    let result = TestRunner::new_with_rng(config, rng).run(&program(search.replacing), |program| {
        let outcome = judge(&program);
        if let Some((first, _)) = &*failure.borrow() {
            prop_assert_ne!(&outcome, first);
            return Ok(());
        }
        add(&counts.generated);
        match outcome {
            Outcome::Same => add(&counts.same),
            Outcome::Blocked => add(&counts.blocked),
            Outcome::Different(_) | Outcome::Invalid(_) => {
                let message = format!("{outcome:?}");
                failure.replace(Some((outcome, program)));
                return Err(TestCaseError::fail(message));
            }
        }
        Ok(())
    });
    let reduced = match result {
        Ok(()) => None,
        Err(TestError::Fail(_, smallest)) => {
            let (outcome, first) = failure.take().expect("the first failure");
            Some(Reduced {
                outcome,
                first,
                smallest,
            })
        }
        Err(TestError::Abort(reason)) => panic!("could not generate programs: {reason}"),
    };
    (counts, reduced)
}

fn explore_packages(search: Search, directory: &Path, defect: &str) -> (Counts, Option<Reduced>) {
    if directory.exists() {
        fs::remove_dir_all(directory).expect("clear the last failure");
    }
    let (counts, reduced) = explore(search, |program| {
        let outcome = compare(program, defect);
        let first = directory.join("first");
        if !matches!(outcome, Outcome::Same | Outcome::Blocked) && !first.exists() {
            program.save(&first, defect);
        }
        outcome
    });
    println!("seed {}: {counts:?}", search.seed);
    if let Some(reduced) = &reduced {
        reduced.smallest.save(&directory.join("smallest"), defect);
        println!("{:?}\n{}", reduced.outcome, reduced.smallest.describe());
    }
    (counts, reduced)
}

fn failures() -> PathBuf {
    Path::new(env!("CARGO_TARGET_TMPDIR")).join("generated")
}

fn assert_programs_behave_the_same(seed: u64, cases: u32, replacing: f64) {
    let directory = failures().join(format!("{seed}-{replacing}"));
    let (counts, reduced) = explore_packages(
        Search {
            seed,
            cases,
            shrinking_steps: SHRINKING_STEPS,
            replacing,
        },
        &directory,
        NO_DEFECT,
    );
    if let Some(reduced) = reduced {
        panic!(
            "{:?} after {counts:?}\n{}\nsaved in {}\nreplay with SLINKER_GENERATED_SEED={seed} SLINKER_GENERATED_CASES={cases} SLINKER_GENERATED_REPLACING={replacing} cargo test -p slinker-cli --test suite generated_programs_from_a_chosen_seed -- --ignored",
            reduced.outcome,
            reduced.smallest.describe(),
            directory.display()
        );
    }
    assert!(
        counts.same.get() * 2 >= counts.generated.get(),
        "too few programs were compared: {counts:?}"
    );
}

#[test]
fn a_planted_defect_is_caught_and_shrunk_to_a_case_that_replays() {
    let directory = failures().join("planted");
    let (_, reduced) = explore_packages(
        Search {
            seed: 1,
            cases: 12,
            shrinking_steps: PLANTED_SHRINKING_STEPS,
            replacing: ORDINARY,
        },
        &directory,
        LOSE_LINKED_STATE,
    );
    let reduced = reduced.expect("the planted defect was not caught");
    assert_eq!(reduced.outcome, Outcome::Different("absent".into()));
    assert!(reduced.smallest.size() < reduced.first.size());
    assert_eq!(reduced.smallest.invocations.len(), 1);
    for saved in ["first", "smallest"].map(|name| directory.join(name)) {
        let replayed = compare_packages(&saved.join("linkdep"), &saved.join("linkroot"));
        assert_eq!(replayed, reduced.outcome);
    }
    assert_eq!(compare(&reduced.smallest, NO_DEFECT), Outcome::Same);
}

#[test]
fn generated_programs_from_seed_1() {
    assert_programs_behave_the_same(1, FIXED_CASES, ORDINARY);
}

#[test]
fn generated_programs_from_seed_2() {
    assert_programs_behave_the_same(2, FIXED_CASES, ORDINARY);
}

#[test]
fn generated_programs_that_replace_compiler_names_from_seed_3() {
    assert_programs_behave_the_same(3, FIXED_CASES, REPLACING);
}

#[test]
#[ignore = "needs a seed and a number of cases; the scheduled run supplies them"]
fn generated_programs_from_a_chosen_seed() {
    let setting = |name: &str| {
        std::env::var(name)
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or_else(|| panic!("set {name} to a number"))
    };
    let cases = u32::try_from(setting("SLINKER_GENERATED_CASES")).expect("a case count");
    let replacing = std::env::var("SLINKER_GENERATED_REPLACING").map_or(MIXED, |share| {
        share.parse().expect("a share between 0 and 1")
    });
    assert_programs_behave_the_same(setting("SLINKER_GENERATED_SEED"), cases, replacing);
}

#[test]
fn a_seed_replays_and_a_failure_shrinks_to_the_same_failure() {
    let warns = |program: &Program| {
        let rendered = program.render();
        if rendered.root.1.contains("careful") {
            Outcome::Different("absent".into())
        } else if rendered.linked.1.contains("careful") {
            Outcome::Different("loaded".into())
        } else {
            Outcome::Same
        }
    };
    let run = || {
        explore(
            Search {
                seed: 1,
                cases: 200,
                shrinking_steps: SHRINKING_STEPS,
                replacing: MIXED,
            },
            warns,
        )
        .1
        .expect("a failing program")
    };
    let (one, two) = (run(), run());
    assert_eq!(format!("{:?}", one.smallest), format!("{:?}", two.smallest));
    assert_eq!(warns(&one.first), one.outcome);
    assert_eq!(warns(&one.smallest), one.outcome);
    assert!(one.smallest.size() < one.first.size());
}
