use crate::common::{LinkedFixture, discover_r_home, on_analysis_stack, session_options, tree};
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestError, TestRng, TestRunner};
use slinker_core::verify::{DEFAULT_TIME_LIMIT, VerifyError, verify};
use std::cell::{Cell, RefCell};
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};

const FIXED_CASES: u32 = 2;
const SHRINKING_STEPS: u32 = 24;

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

#[derive(Clone, Debug)]
struct Function {
    default: Expression,
    body: Expression,
}

#[derive(Clone, Debug)]
struct Package {
    functions: Vec<Function>,
    start: Expression,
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

fn expression() -> impl Strategy<Value = Expression> {
    let leaf = prop_oneof![
        Just(Expression::First),
        (0..9_i8).prop_map(Expression::Number),
        Just(Expression::Text),
        Just(Expression::Second),
        Just(Expression::Start),
        Just(Expression::Count),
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
            1 => (signal, one).prop_map(|(signal, value)| Expression::Signal(signal, value)),
        ]
    })
}

fn package() -> impl Strategy<Value = Package> {
    let function =
        (expression(), expression()).prop_map(|(default, body)| Function { default, body });
    (vec(function, 1..4), expression()).prop_map(|(functions, start)| Package { functions, start })
}

fn program() -> impl Strategy<Value = Program> {
    let argument = prop_oneof![
        (0..9_i8).prop_map(Argument::Number),
        Just(Argument::Vector),
        Just(Argument::Null)
    ];
    (
        package(),
        package(),
        any::<bool>(),
        vec((any::<u8>(), argument), 1..5),
    )
        .prop_map(|(linked, root, load_hook, invocations)| Program {
            linked,
            root,
            load_hook,
            invocations,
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
    }
}

fn render_package(package: &Package, own: &str, linked: usize) -> String {
    let mut code = String::new();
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
        Rendered {
            linked: (
                format!(
                    "export({linked}, bump, count, describe)\nS3method(describe, default)\nS3method(describe, dot)\n"
                ),
                linked_code,
            ),
            root: (
                format!(
                    "importFrom(linkdep, {linked}, bump, describe)\nexport({}, {linked}, peek)\nS3method(describe, dash)\n",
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

    fn fixture(&self) -> LinkedFixture {
        let rendered = self.render();
        let fixture = LinkedFixture::new(
            (&rendered.linked.0, &rendered.linked.1),
            (&rendered.root.0, &rendered.root.1),
        );
        let tests = fixture.root().join("tests");
        fs::create_dir(&tests).expect("tests directory");
        fs::write(tests.join("calls.R"), rendered.calls).expect("calls");
        fixture
    }

    fn save(&self, directory: &Path) {
        let fixture = self.fixture();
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

fn compare(program: &Program) -> Outcome {
    let fixture = program.fixture();
    let options = session_options(vec![fixture.build_library()]);
    match on_analysis_stack(|| {
        verify(
            fixture.root(),
            &options,
            discover_r_home(),
            DEFAULT_TIME_LIMIT,
        )
    }) {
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
        Err(error) if error.blockers().is_some() => Outcome::Blocked,
        Err(VerifyError::Session(error)) => Outcome::Different(format!("build failed: {error}")),
        Err(error) => Outcome::Invalid(error.to_string()),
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

fn explore(
    seed: u64,
    cases: u32,
    judge: impl Fn(&Program) -> Outcome,
) -> (Counts, Option<Reduced>) {
    let mut bytes = [0; 32];
    bytes[..8].copy_from_slice(&seed.to_le_bytes());
    let config = Config {
        cases,
        max_shrink_iters: SHRINKING_STEPS,
        failure_persistence: None,
        ..Config::default()
    };
    let rng = TestRng::from_seed(RngAlgorithm::ChaCha, &bytes);
    let counts = Counts::default();
    let failure: RefCell<Option<(Outcome, Program)>> = RefCell::default();
    let add = |count: &Cell<u32>| count.set(count.get() + 1);
    let result = TestRunner::new_with_rng(config, rng).run(&program(), |program| {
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

fn directory(seed: u64) -> PathBuf {
    Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("generated")
        .join(seed.to_string())
}

fn assert_programs_behave_the_same(seed: u64, cases: u32) {
    let directory = directory(seed);
    if directory.exists() {
        fs::remove_dir_all(&directory).expect("clear the last failure of this seed");
    }
    let (counts, reduced) = explore(seed, cases, |program| {
        let outcome = compare(program);
        let first = directory.join("first");
        if !matches!(outcome, Outcome::Same | Outcome::Blocked) && !first.exists() {
            program.save(&first);
        }
        outcome
    });
    println!("seed {seed}: {counts:?}");
    if let Some(reduced) = reduced {
        reduced.smallest.save(&directory.join("smallest"));
        let rendered = reduced.smallest.render();
        panic!(
            "{:?} after {counts:?}\nlinkdep:\n{}\nlinkroot:\n{}\ncalls:\n{}\nsaved in {}\nreplay with SLINKER_GENERATED_SEED={seed} SLINKER_GENERATED_CASES={cases} cargo test -p slinker-cli --test suite generated_programs_from_a_chosen_seed -- --ignored",
            reduced.outcome,
            rendered.linked.1,
            rendered.root.1,
            rendered.calls,
            directory.display()
        );
    }
    assert!(
        counts.same.get() * 2 >= counts.generated.get(),
        "too few programs were compared: {counts:?}"
    );
}

#[test]
fn generated_programs_from_seed_1() {
    assert_programs_behave_the_same(1, FIXED_CASES);
}

#[test]
fn generated_programs_from_seed_2() {
    assert_programs_behave_the_same(2, FIXED_CASES);
}

#[test]
fn generated_programs_from_seed_3() {
    assert_programs_behave_the_same(3, FIXED_CASES);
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
    assert_programs_behave_the_same(setting("SLINKER_GENERATED_SEED"), cases);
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
    let run = || explore(1, 200, warns).1.expect("a failing program");
    let (one, two) = (run(), run());
    assert_eq!(format!("{:?}", one.smallest), format!("{:?}", two.smallest));
    assert_eq!(warns(&one.first), one.outcome);
    assert_eq!(warns(&one.smallest), one.outcome);
    let size = |program: &Program| {
        let rendered = program.render();
        rendered.linked.1.len() + rendered.root.1.len() + rendered.calls.len()
    };
    assert!(size(&one.smallest) < size(&one.first));
}
