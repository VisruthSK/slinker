use super::call::{Callee, Dispatched, Matched, Site};
use super::dispatch::{Fallback, Generic, dispatches_internally};
use super::environment::{Argument, Content, EnvironmentId, Openness, Place, Promise};
use super::evaluate::quoted;
use super::value::{Contents, Object, Owner, Part, Truth, Value};
use super::{Attempt, Cover, Finding, Stop, Traced, Tracer};
use crate::analysis::arguments::affects_or_reads_the_session;
use crate::package::{
    Atom, BaseFunctionKind, BindingName, ClassName, ConstantArgument, ConstantCall, Evaluation,
    FixedObject, KnownValue, NativeSafety, PackageId, PackageProvider, StoredValue, ValueData,
};
use crate::syntax::code::{Code, CodeArgument, CodeCall};
use std::collections::BTreeSet;
use std::sync::Arc;

const CONSTANT_WAYS: usize = 30;
const FORMS: [&str; 27] = [
    "{",
    "(",
    "if",
    "for",
    "while",
    "repeat",
    "break",
    "next",
    "return",
    "quote",
    "~",
    "expression",
    "&&",
    "||",
    "missing",
    "substitute",
    "on.exit",
    "switch",
    "<-",
    "=",
    "<<-",
    "::",
    ":::",
    "UseMethod",
    "NextMethod",
    ".Internal",
    "declare",
];
const COMPILED: [&str; 7] = [
    ".C",
    ".Call",
    ".Call.graphics",
    ".External",
    ".External.graphics",
    ".External2",
    ".Fortran",
];
const LOOKS_UP_NAMES: [&str; 25] = [
    "Recall",
    "as.environment",
    "do.call",
    "dynGet",
    "environment",
    "eval",
    "eval.parent",
    "evalq",
    "get",
    "get0",
    "getExportedValue",
    "getOption",
    "globalenv",
    "loadNamespace",
    "match.fun",
    "mget",
    "options",
    "parent.env",
    "parent.frame",
    "requireNamespace",
    "source",
    "sys.frame",
    "sys.frames",
    "sys.function",
    "sys.source",
];
const ONLY_READS_THE_SESSION: [&str; 8] = [
    "Sys.Date",
    "Sys.getlocale",
    "Sys.localeconv",
    "Sys.time",
    "date",
    "file.mtime",
    "l10n_info",
    "proc.time",
];
const ALWAYS_SHOWS_OUTPUT: [&str; 6] = [
    "cat",
    "message",
    "packageStartupMessage",
    "print",
    "warning",
    "writeLines",
];

const APPLIED_ONE_BY_ONE: usize = 8;

enum Routine {
    Returns(FixedObject),
    Proven(Compiled),
    InUnprovenLibrary(PackageId),
    Unknown,
}

struct Compiled {
    session_effects: Vec<crate::package::SymbolName>,
    callbacks: Vec<BindingName>,
    runs: Runs,
    returned_classes: Option<Vec<ClassName>>,
}

enum Runs {
    AnyArgument,
    Arguments(Vec<usize>),
}

impl Runs {
    fn includes(&self, position: usize) -> bool {
        match self {
            Self::AnyArgument => true,
            Self::Arguments(positions) => positions.contains(&position),
        }
    }
}

fn routine_named(caller: PackageId, routine: &Value) -> Option<(PackageId, Atom)> {
    if let Some(symbol) = routine
        .sole_constant()
        .and_then(|name| name.single_string())
    {
        return Some((caller, symbol.clone()));
    }
    let is_null =
        |part: &Part| matches!(part, Part::Constant(value) if value.data == ValueData::Null);
    let possible = routine
        .parts()
        .iter()
        .filter(|part| !is_null(part))
        .collect::<Vec<_>>();
    let [Part::Object(object)] = possible.as_slice() else {
        return None;
    };
    let Contents::Ordered(fields) = &object.contents else {
        return None;
    };
    let field = |wanted: &str| {
        fields
            .iter()
            .find(|(name, _)| name.as_deref() == Some(wanted))
            .map(|(_, value)| value)
    };
    let [Part::RoutineAddress(package)] = field("address")?.parts() else {
        return None;
    };
    let symbol = field("name")?.sole_constant()?.single_string()?.clone();
    (!routine.may_be_anything()).then_some((*package, symbol))
}

impl<P: PackageProvider> Tracer<'_, P> {
    pub(super) fn call_installed(
        &mut self,
        owner: Owner,
        name: &BindingName,
        arguments: &[Argument],
        caller: EnvironmentId,
        site: &Site,
        dispatched: Option<Dispatched>,
    ) -> Traced<Value> {
        if !self.may_survive_a_failure()
            && self.never_returns(owner, name)?
            && !self.are_given_an_outside_return(arguments, caller)?
        {
            return Ok(Value::impossible());
        }
        let platform = match owner {
            Owner::Base => Some("base".into()),
            Owner::Package(package) if self.state.packages.is_platform(package) => {
                Some(self.package_name(owner))
            }
            Owner::Package(_) => None,
        };
        let Some(platform) = platform else {
            return self.follow(owner, name, arguments, caller, site, dispatched);
        };
        if owner == Owner::Base
            && let Some(primitive) = self.primitive_name(name)?
        {
            return self.call_primitive(&primitive, arguments, caller, site);
        }
        if let Some(value) = self.modelled(&platform, name, arguments, caller, site)? {
            return Ok(value);
        }
        if affects_or_reads_the_session(&platform, name) {
            return self.session_effect(name, arguments);
        }
        let summary = if self.looks_up_names(owner, name)? {
            None
        } else {
            self.untouched_by_packages(arguments)?
        };
        let Some(summary) = summary else {
            return self.follow(owner, name, arguments, caller, site, dispatched);
        };
        let mark = self.log.len();
        let named = self.outside_classes_named;
        let value = self
            .in_doubt(|tracer| tracer.follow(owner, name, arguments, caller, site, dispatched))?;
        if !self.found_since(mark) || self.outside_classes_named != named {
            self.notice_findings(mark);
            return Ok(value);
        }
        self.withdraw_doubts(mark);
        self.notice_findings(mark);
        Ok(summary)
    }

    pub(super) fn followed_cleanly(
        &mut self,
        follow: impl FnOnce(&mut Self) -> Traced<Value>,
    ) -> Traced<Option<Value>> {
        if self.cover != Cover::None {
            return follow(self).map(Some);
        }
        let mark = self.log.len();
        let flows = self
            .stack
            .iter()
            .map(|frame| self.frames[frame.0].environment)
            .map(|environment| (environment, self.environments.flow_version(environment)))
            .collect::<Vec<_>>();
        let (handlers, cleanups) = (self.handlers, self.cleanups);
        let watchers = (self.watchers, self.is_watched);
        let alternatives = self.alternatives;
        let exits = (self.exits, self.exits_elsewhere);
        let named = self.outside_classes_named;
        let outer = self.attempt.replace(Attempt::default());
        let followed = follow(self);
        self.attempt = outer;
        match followed {
            Err(Stop::Unclean) => {
                self.log.truncate(mark);
                (self.handlers, self.cleanups) = (handlers, cleanups);
                (self.watchers, self.is_watched) = watchers;
                self.alternatives = alternatives;
                (self.exits, self.exits_elsewhere) = exits;
                self.outside_classes_named = named;
                self.dispatching = None;
                for (environment, version) in flows {
                    if self.environments.flow_version(environment) != version {
                        self.environments.forget_flow(environment);
                    }
                }
                Ok(None)
            }
            Err(stop) => Err(stop),
            Ok(_) if self.found_since(mark) => {
                self.withdraw_findings(mark);
                Ok(None)
            }
            Ok(value) => Ok(Some(value)),
        }
    }

    pub(super) fn in_doubt(
        &mut self,
        follow: impl FnOnce(&mut Self) -> Traced<Value>,
    ) -> Traced<Value> {
        if let Some(attempt) = &mut self.attempt {
            attempt.doubts += 1;
        }
        let value = follow(self)?;
        if let Some(attempt) = &mut self.attempt {
            attempt.doubts -= 1;
        }
        Ok(value)
    }

    pub(super) fn stop_if_unclean(&self) -> Traced<()> {
        match self.attempt {
            Some(Attempt {
                is_unclean: true, ..
            }) => Err(Stop::Unclean),
            _ => Ok(()),
        }
    }

    fn follow(
        &mut self,
        owner: Owner,
        name: &BindingName,
        arguments: &[Argument],
        caller: EnvironmentId,
        site: &Site,
        dispatched: Option<Dispatched>,
    ) -> Traced<Value> {
        let Some(closure) = self.installed_function(owner, name)? else {
            return self.unknown_call(arguments, site);
        };
        self.call_closure(
            &Callee::Installed(owner, name.clone()),
            owner,
            &closure,
            arguments,
            caller,
            site,
            dispatched,
        )
    }

    fn untouched_by_packages(&mut self, arguments: &[Argument]) -> Traced<Option<Value>> {
        if self.methods.replace_base {
            return Ok(None);
        }
        let mut values = self.argument_values(arguments)?;
        if values.iter().any(Value::is_impossible) {
            return Ok(Some(Value::impossible()));
        }
        let mut may_hold_code = false;
        for value in &mut values {
            may_hold_code |= value.holds_code();
            *value = value.without_code();
        }
        if !self.cannot_reach_packages(&values) {
            return Ok(None);
        }
        let made = self.made_by_base(&values);
        Ok(Some(if may_hold_code {
            self.domain.join(&made, &Part::AnyCode.into())
        } else {
            made
        }))
    }

    fn looks_up_names(&mut self, owner: Owner, name: &BindingName) -> Traced<bool> {
        let key = (owner, name.clone());
        if let Some(known) = self.looks_up_names.get(&key) {
            return Ok(*known);
        }
        let looks = match self.installed_function(owner, name)? {
            Some(closure) => {
                let mut names = BTreeSet::new();
                super::call::all_names(&closure.code.body, &mut names);
                for parameter in &closure.code.parameters {
                    if let Some(default) = &parameter.default {
                        super::call::all_names(default, &mut names);
                    }
                }
                names
                    .iter()
                    .any(|name| LOOKS_UP_NAMES.contains(&name.as_str()))
            }
            None => true,
        };
        self.looks_up_names.insert(key, looks);
        Ok(looks)
    }

    fn session_effect(&mut self, name: &str, arguments: &[Argument]) -> Traced<Value> {
        let values = self.argument_values(arguments)?;
        if values.iter().any(Value::is_impossible) {
            return Ok(Value::impossible());
        }
        let only_reads = ONLY_READS_THE_SESSION.contains(&name)
            || (matches!(name, ".libPaths" | "RNGkind") && arguments.is_empty());
        if !only_reads && !self.writes_to_a_file(name, arguments)? {
            if self.cover != Cover::None
                && self.alternatives == 0
                && ALWAYS_SHOWS_OUTPUT.contains(&name)
            {
                self.log_finding(Finding::Contradiction(name.into()), false);
            }
            self.report(Finding::Effect(name.into()));
        }
        Ok(self.made_by_base(&[]))
    }

    fn writes_to_a_file(&mut self, name: &str, arguments: &[Argument]) -> Traced<bool> {
        let (formals, writes_a_file_by_default): (&[&str], _) = match name {
            "write" => (&["x", "file", "ncolumns", "append", "sep"], true),
            "dump" => (
                &["list", "file", "append", "control", "envir", "evaluate"],
                true,
            ),
            "write.csv" | "write.csv2" | "write.table" => (&["x", "file"], false),
            _ => return Ok(false),
        };
        let matched = self.matched(formals, arguments);
        if matched.spread.is_some() {
            return Ok(false);
        }
        Ok(match self.given_value(&matched, "file")? {
            Some(file) => file
                .only_strings()
                .is_some_and(|files| files.iter().all(|file| !file.is_empty())),
            None => writes_a_file_by_default,
        })
    }

    pub(super) fn constants_of(&self, value: &Value) -> Option<Vec<KnownValue>> {
        if value.may_be_anything() || value.parts().is_empty() {
            return None;
        }
        value
            .parts()
            .iter()
            .map(|part| match part {
                Part::Constant(value) => Some(KnownValue::clone(value)),
                Part::Object(object) => self.constant_list(object),
                _ => None,
            })
            .collect()
    }

    fn constant_list(&self, object: &Object) -> Option<KnownValue> {
        let Contents::Ordered(elements) = &object.contents else {
            return None;
        };
        if !object.attributes.is_impossible() {
            return None;
        }
        let mut values = Vec::new();
        for (_, value) in elements {
            let mut constants = self.constants_of(value)?;
            let only = constants.pop()?;
            if !constants.is_empty() {
                return None;
            }
            values.push(StoredValue::Known(only));
        }
        let mut list = KnownValue::plain(ValueData::List(values));
        if elements.iter().any(|(name, _)| name.is_some()) {
            list.attributes.push((
                "names".into(),
                StoredValue::Known(KnownValue::plain(ValueData::Character(
                    elements
                        .iter()
                        .map(|(name, _)| Some(name.clone().unwrap_or_else(|| "".into())))
                        .collect(),
                ))),
            ));
        }
        if !object.classes.is_empty() {
            list.attributes.push((
                "class".into(),
                StoredValue::Known(KnownValue::plain(ValueData::Character(
                    object
                        .classes
                        .iter()
                        .map(|class| Some(class.as_str().into()))
                        .collect(),
                ))),
            ));
        }
        Some(list)
    }

    pub(super) fn each_applied(
        &mut self,
        function: &Value,
        over: &Value,
        more: &[Argument],
        caller: EnvironmentId,
        site: &Site,
    ) -> Traced<Option<Value>> {
        let elements = match over.parts() {
            _ if over.may_be_anything() => return Ok(None),
            [Part::Constant(constant)]
                if matches!(
                    constant.data,
                    ValueData::Null
                        | ValueData::Logical(_)
                        | ValueData::Integer(_)
                        | ValueData::Double(_)
                        | ValueData::Character(_)
                        | ValueData::List(_)
                ) =>
            {
                self.elements_of_constant(constant)
            }
            [Part::Object(object)] => match &object.contents {
                Contents::Ordered(elements) => elements.clone(),
                _ => return Ok(None),
            },
            _ => return Ok(None),
        };
        if elements.len() > APPLIED_ONE_BY_ONE {
            return Ok(None);
        }
        let mut returned = Vec::new();
        for (position, (name, element)) in elements.into_iter().enumerate() {
            let mut passed = vec![Argument::known(element)];
            passed.extend_from_slice(more);
            let site = site.within(&format!("element {position}"));
            let value = self.call_value(function, &passed, caller, &site)?;
            if value.is_impossible() {
                return Ok(Some(value));
            }
            returned.push((name, value));
        }
        Ok(Some(
            self.domain
                .settled(Object::list(Contents::Ordered(returned))),
        ))
    }

    pub(super) fn constant_call(
        &mut self,
        kind: BaseFunctionKind,
        name: &str,
        arguments: &[Argument],
    ) -> Traced<Option<Value>> {
        let target = self.state.packages.target_environment();
        if self.methods.replace_base || !crate::package::is_settled(target, kind, name) {
            return Ok(None);
        }
        let mut ways: Vec<Vec<ConstantArgument>> = vec![Vec::new()];
        for argument in arguments {
            if matches!(argument.content, Content::AnyNumberOf(_)) {
                return Ok(None);
            }
            let choices = if argument.content == Content::Empty {
                vec![None]
            } else {
                let value = self.argument_value(argument)?;
                if value.is_impossible() {
                    return Ok(Some(value));
                }
                let matters = self
                    .domain
                    .inert_classes(&value)
                    .is_none_or(|classes| !classes.is_empty());
                match self.constants_of(&value) {
                    Some(constants) if !matters => constants.into_iter().map(Some).collect(),
                    _ => return Ok(None),
                }
            };
            if ways.len() * choices.len() > CONSTANT_WAYS {
                return Ok(None);
            }
            ways = ways
                .iter()
                .flat_map(|way| {
                    choices.iter().map(|choice| {
                        let mut way = way.clone();
                        way.push(ConstantArgument {
                            name: argument.name.clone().filter(|name| !name.is_empty()),
                            value: choice.clone(),
                        });
                        way
                    })
                })
                .collect();
        }
        let calls = ways
            .into_iter()
            .map(|way| ConstantCall::new(self.state.packages.target_environment(), kind, name, way))
            .collect::<Option<Vec<_>>>();
        let Some(calls) = calls else {
            return Ok(None);
        };
        let mut result = Value::impossible();
        for call in calls {
            let value = match self.state.packages.evaluate(&call)? {
                Evaluation::Value(value) => {
                    let value = evaluated(&value);
                    if value.may_be_anything() {
                        return Ok(None);
                    }
                    value
                }
                Evaluation::Warns => {
                    self.report(Finding::Effect(format!("warning() in {name}").into()));
                    self.unfollowed()
                }
                Evaluation::Fails => continue,
            };
            result = self.domain.join(&result, &value);
        }
        Ok(Some(result))
    }

    pub(super) fn call_primitive(
        &mut self,
        name: &str,
        arguments: &[Argument],
        caller: EnvironmentId,
        site: &Site,
    ) -> Traced<Value> {
        if FORMS.contains(&name) {
            return self.form_called_as_a_function(name, arguments, caller, site);
        }
        if COMPILED.contains(&name) {
            return self.compiled_call(name, arguments, caller, site);
        }
        match name {
            "list" => return self.list_of(arguments),
            "forceAndCall" => {
                let Some(function) = arguments.get(1).cloned() else {
                    return Ok(Value::impossible());
                };
                let function = self.argument_value(&function)?;
                return self.call_value(&function, &arguments[2..], caller, site);
            }
            _ => {}
        }
        let values = self.argument_values(arguments)?;
        if values.iter().any(Value::is_impossible) {
            return Ok(Value::impossible());
        }
        if affects_or_reads_the_session("base", name) {
            return self.session_effect(name, arguments);
        }
        if let Some(value) = self.constant_call(BaseFunctionKind::Primitive, name, arguments)? {
            return Ok(value);
        }
        if !dispatches_internally(name) || arguments.is_empty() {
            return self.primitive_default(name, arguments, caller, site);
        }
        let is_operator = super::dispatch::group_of(name) == Some("Ops");
        let positions = if is_operator && values.len() > 1 {
            2
        } else {
            1
        };
        let mut result = Value::impossible();
        for (position, object) in values.iter().enumerate().take(positions) {
            if position > 0 && self.domain.is_unclassed(object) {
                continue;
            }
            let value = self.dispatch(
                &Generic {
                    name,
                    owner: Owner::Base,
                    fallback: Fallback::Primitive(name.into()),
                    position,
                    scope: None,
                },
                object,
                arguments,
                caller,
                site,
            )?;
            result = self.domain.join(&result, &value);
        }
        Ok(result)
    }

    fn form_called_as_a_function(
        &mut self,
        name: &str,
        arguments: &[Argument],
        caller: EnvironmentId,
        site: &Site,
    ) -> Traced<Value> {
        let mut environment = None;
        let mut written = Vec::new();
        for argument in arguments {
            let Content::Waiting(promise) = &argument.content else {
                return self.unknown_call(arguments, site);
            };
            if *environment.get_or_insert(promise.environment) != promise.environment {
                return self.unknown_call(arguments, site);
            }
            written.push(CodeArgument {
                name: argument.name.clone(),
                value: Some(promise.code.clone()),
            });
        }
        let Some(span) = site.span.clone() else {
            return self.unknown_call(arguments, site);
        };
        let call = Arc::new(CodeCall {
            function: Code::Name(name.into()),
            arguments: written,
            span,
        });
        match self.special_form(name, &call, environment.unwrap_or(caller))? {
            Some(value) => Ok(value),
            None => self.unknown_call(arguments, site),
        }
    }

    fn list_of(&mut self, arguments: &[Argument]) -> Traced<Value> {
        let mut elements = Vec::new();
        let mut rest = Value::impossible();
        for argument in arguments {
            let value = self.argument_value(argument)?;
            if let Content::AnyNumberOf(_) = argument.content {
                rest = self.domain.join(&rest, &value);
            } else if value.is_impossible() {
                return Ok(value);
            } else {
                elements.push((argument.name.clone().filter(|name| !name.is_empty()), value));
            }
        }
        let ordered = Contents::Ordered(elements);
        let contents = if rest.is_impossible() {
            ordered
        } else {
            let (fields, unnamed) = self.domain.fields(&ordered);
            Contents::Mixed {
                fields,
                rest: self.domain.join(&unnamed, &rest),
            }
        };
        Ok(self.domain.settled(Object::list(contents)))
    }

    fn compiled_call(
        &mut self,
        name: &str,
        arguments: &[Argument],
        caller: EnvironmentId,
        site: &Site,
    ) -> Traced<Value> {
        let mut values = Vec::new();
        for argument in arguments {
            let value = self.argument_value(argument)?;
            if value.is_impossible() {
                return Ok(value);
            }
            values.push(value);
        }
        let owner = self.owner_of(caller);
        let Owner::Package(package) = owner else {
            return self.compiled_by_base(&values, site);
        };
        let selector = values
            .first()
            .and_then(|routine| routine_named(package, routine))
            .map_or_else(|| Atom::from("an unknown routine"), |(_, symbol)| symbol);
        if self.state.packages.is_platform(package) {
            return self.compiled_by_base(&values, site);
        }
        let has_package = arguments
            .iter()
            .any(|argument| argument.name.as_deref() == Some("PACKAGE"));
        let routine = match values.first() {
            Some(routine) if !has_package => self.routine_called(package, routine)?,
            _ => Routine::Unknown,
        };
        if let Routine::Returns(object) = routine {
            return Ok(match object {
                FixedObject::MissingArgument => quoted(&Code::Name("".into())),
                FixedObject::Null => Value::null(),
            });
        }
        let Routine::Proven(facts) = routine else {
            self.report(match routine {
                Routine::InUnprovenLibrary(package) => {
                    Finding::UnprovenLibrary(self.package_name(Owner::Package(package)))
                }
                _ => Finding::UnknownFunction(format!("{name}({selector})").into()),
            });
            if self.follows_unknown_calls() {
                for value in &values {
                    self.expose(value)?;
                }
            }
            return Ok(self.unfollowed());
        };
        if !facts.session_effects.is_empty() {
            self.report(Finding::Effect(
                format!(
                    "{name}({selector}) into compiled code that can use {}",
                    facts.session_effects.join(", ")
                )
                .into(),
            ));
        }
        for (position, value) in values.iter().enumerate().skip(1) {
            for environment in value.environments() {
                self.where_errors_may_be_caught(|tracer| tracer.force_everything_in(environment))?;
            }
            if facts.runs.includes(position) {
                self.expose_unless_blocked(value)?;
            }
        }
        if name == ".External2" {
            self.where_errors_may_be_caught(|tracer| tracer.force_everything_in(caller))?;
        }
        for callback in &facts.callbacks {
            let function = match self.member_of_namespace(owner, callback)? {
                Some(value) => value.functions(),
                None => continue,
            };
            if self.cover == Cover::Hook {
                continue;
            }
            let global = self.global();
            self.where_errors_may_be_caught(|tracer| {
                tracer.call_value(
                    &function,
                    &[Argument::any_number_of(Value::unknown())],
                    global,
                    &site.within(callback),
                )
            })?;
        }
        let data = match &facts.returned_classes {
            None => return Ok(Value::unknown()),
            Some(classes) if classes.is_empty() => Value::plain(),
            Some(classes) => Part::Inert(
                self.domain
                    .set_of(self.domain.matter(classes).cloned().collect()),
            )
            .into(),
        };
        values.remove(0);
        values.push(Object::list(Contents::Unlisted(data.clone())).into());
        values.push(data);
        Ok(self.domain.join_all(values))
    }

    fn routine_called(&mut self, caller: PackageId, routine: &Value) -> Traced<Routine> {
        let Some((package, symbol)) = routine_named(caller, routine) else {
            return Ok(Routine::Unknown);
        };
        let index = self.state.packages.index(package)?;
        let mut holders = index.dynlibs.iter().filter(|component| {
            component.bindings().any(|bound| bound.symbol == *symbol)
                || component
                    .library
                    .routines()
                    .is_some_and(|routines| routines.names().contains(symbol.as_str()))
        });
        Ok(match (holders.next(), holders.next()) {
            (Some(component), None) if component.fixed_results.contains_key(symbol.as_str()) => {
                Routine::Returns(component.fixed_results[symbol.as_str()])
            }
            (Some(component), None) => match &component.safety {
                NativeSafety::Safe(facts) => Routine::Proven(Compiled {
                    session_effects: facts.session_effects.clone(),
                    callbacks: facts.callbacks.clone(),
                    runs: if facts.may_run_r() {
                        Runs::AnyArgument
                    } else {
                        Runs::Arguments(Vec::new())
                    },
                    returned_classes: facts.returned_classes.clone(),
                }),
                NativeSafety::Summarized(summaries) => summaries
                    .iter()
                    .find(|summary| summary.selector == *symbol)
                    .map_or(Routine::Unknown, |summary| {
                        Routine::Proven(Compiled {
                            session_effects: Vec::new(),
                            callbacks: Vec::new(),
                            runs: Runs::Arguments(summary.callback_arguments.clone()),
                            returned_classes: summary.returned_classes.clone(),
                        })
                    }),
                NativeSafety::Unproven(_) | NativeSafety::Unsupported(_) => {
                    Routine::InUnprovenLibrary(package)
                }
            },
            _ => Routine::Unknown,
        })
    }

    fn compiled_by_base(&mut self, values: &[Value], site: &Site) -> Traced<Value> {
        let given = values.get(1..).unwrap_or_default();
        let is_inert = given.iter().all(|value| self.domain.is_inert(value));
        if is_inert {
            self.report_unlisted("compiled code");
            return Ok(self.made_by_base(given));
        }
        let arguments = given
            .iter()
            .cloned()
            .map(Argument::known)
            .collect::<Vec<_>>();
        self.unknown_call(&arguments, site)
    }

    fn expose_unless_blocked(&mut self, value: &Value) -> Traced<()> {
        if self.cover == Cover::Hook {
            return Ok(());
        }
        self.expose(value)
    }

    fn force_everything_in(&mut self, environment: EnvironmentId) -> Traced<()> {
        let promises = self
            .environments
            .get(environment)
            .bindings
            .values()
            .flat_map(|binding| binding.promises.iter().cloned())
            .collect::<Vec<Arc<Promise>>>();
        let slots = self
            .environments
            .get(environment)
            .bindings
            .values()
            .flat_map(|binding| binding.slots.iter().copied())
            .collect::<BTreeSet<_>>();
        for slot in slots {
            self.use_slot(slot);
        }
        for promise in promises {
            self.force(&promise)?;
        }
        for name in self.environments.computed_names(environment) {
            self.run_active_binding(environment, &name, &[])?;
        }
        Ok(())
    }

    pub(super) fn modelled(
        &mut self,
        package: &str,
        name: &str,
        arguments: &[Argument],
        caller: EnvironmentId,
        site: &Site,
    ) -> Traced<Option<Value>> {
        if package == "utils" && name == "getFromNamespace" {
            let matched = self.matched(&["x", "ns"], arguments);
            return self.exported(&matched, "ns", "x").map(Some);
        }
        if package == "base" && name == "loadedNamespaces" {
            return Ok(Some(Value::plain()));
        }
        if package == "utils" && name == "packageVersion" {
            let is_impossible = self
                .argument_values(arguments)?
                .iter()
                .any(Value::is_impossible);
            return Ok(Some(if is_impossible {
                Value::impossible()
            } else {
                Part::Object(Arc::new(Object {
                    classes: vec!["package_version".into(), "numeric_version".into()],
                    contents: Contents::Unlisted(Value::plain()),
                    attributes: Value::impossible(),
                }))
                .into()
            }));
        }
        if package != "base" {
            return Ok(None);
        }
        macro_rules! given {
            ($matched:expr, $formal:expr, $default:expr) => {
                match self.given_value(&$matched, $formal)? {
                    Some(value) if value.is_impossible() => return Ok(Some(value)),
                    Some(value) => value,
                    None => $default,
                }
            };
        }
        let value = match name {
            "environment" => {
                let matched = self.matched(&["fun"], arguments);
                let function = given!(matched, "fun", Value::null());
                self.environment_of(&function, caller)
            }
            "parent.frame" => {
                let matched = self.matched(&["n"], arguments);
                let count = given!(matched, "n", integer(1));
                self.calling_frame(&count, caller)
            }
            "sys.function" => match self.frame_of(caller) {
                Some(frame) if arguments.is_empty() => self.function_of(frame),
                _ => Value::unknown(),
            },
            "sys.call" | "match.call" | "sys.calls" | "sys.on.exit" => {
                self.argument_values(arguments)?;
                self.domain.join(&Part::AnyCode.into(), &Value::null())
            }
            "sys.frames" => {
                let frame = self.any_frame();
                self.domain.join(
                    &Object::list(Contents::Unlisted(frame)).into(),
                    &Value::null(),
                )
            }
            "sys.frame" => {
                self.argument_values(arguments)?;
                self.any_frame()
            }
            "dynGet" | "getHook" => {
                self.argument_values(arguments)?;
                Value::unknown()
            }
            "sys.nframe" | "sys.parent" | "sys.parents" => Value::plain(),
            "topenv" => {
                let matched = self.matched(&["envir", "matchThisEnv"], arguments);
                let environment = given!(matched, "envir", caller.into());
                self.top_environment(&environment)
            }
            "asNamespace" | "getNamespace" | ".getNamespace" | "loadNamespace" => {
                let formal = if name == "loadNamespace" {
                    "package"
                } else {
                    "ns"
                };
                let matched = match name {
                    "loadNamespace" => self.matched(&["package", "lib.loc"], arguments),
                    "getNamespace" | ".getNamespace" => Matched {
                        given: arguments
                            .first()
                            .map(|argument| ("ns".into(), argument.clone()))
                            .into_iter()
                            .collect(),
                        dots: Vec::new(),
                        spread: None,
                    },
                    _ => self.matched(&["ns", "base.OK"], arguments),
                };
                let namespace = given!(matched, formal, Value::unknown());
                self.namespaces(&namespace)?
            }
            "requireNamespace" => {
                let matched = self.matched(&["package", "...", "quietly"], arguments);
                let package = given!(matched, "package", Value::unknown());
                self.can_load(&package)?
            }
            "isNamespaceLoaded" => {
                let matched = self.matched(&["name"], arguments);
                let package = given!(matched, "name", Value::unknown());
                self.is_loaded(&package)
            }
            "isNamespace" => {
                let matched = self.matched(&["ns"], arguments);
                let value = given!(matched, "ns", Value::unknown());
                match value.only_environments() {
                    Some(environments) => {
                        self.domain
                            .join_all(environments.into_iter().map(|environment| {
                                match self.environments.place(environment) {
                                    Place::Outside | Place::CallersOf(_) => Value::either(),
                                    Place::Namespace(_) | Place::Base => Value::logical(true),
                                    _ => Value::logical(false),
                                }
                            }))
                    }
                    None => Value::either(),
                }
            }
            "getNamespaceName" => {
                let matched = self.matched(&["ns"], arguments);
                let namespace = given!(matched, "ns", Value::unknown());
                self.namespace_name(&namespace)
            }
            "getNamespaceInfo" | ".getNamespaceInfo" => {
                self.argument_values(arguments)?;
                Object::list(Contents::Unlisted(self.made_by_base(&[]))).into()
            }
            "getExportedValue" => {
                let matched = self.matched(&["ns", "name"], arguments);
                self.exported(&matched, "ns", "name")?
            }
            "stop" => {
                self.argument_values(arguments)?;
                Value::impossible()
            }
            "invokeRestart" | "tryInvokeRestart" => {
                self.argument_values(arguments)?;
                self.exits_elsewhere += 1;
                if name == "invokeRestart" {
                    Value::impossible()
                } else {
                    Value::null()
                }
            }
            "tryCatch" | "try" | "withCallingHandlers" | "withRestarts" => {
                self.with_handlers(name, arguments, caller, site)?
            }
            "suppressWarnings" | "suppressMessages" | "suppressPackageStartupMessages" => {
                let matched = self.matched(&["expr", "classes"], arguments);
                given!(matched, "expr", Value::null())
            }
            "lapply" | "vapply" => {
                let matched = if name == "lapply" {
                    self.matched(&["X", "FUN", "..."], arguments)
                } else {
                    self.matched(&["X", "FUN", "FUN.VALUE", "...", "USE.NAMES"], arguments)
                };
                let over = given!(matched, "X", Value::unknown());
                let function = given!(matched, "FUN", Value::unknown());
                let function = self.as_function(&function, caller)?;
                let over = self.as_list(over, caller, site)?;
                if name == "lapply"
                    && let Some(applied) =
                        self.each_applied(&function, &over, &matched.dots, caller, site)?
                {
                    return Ok(Some(applied));
                }
                let element = self.element(&over, None)?;
                if element.is_impossible() {
                    return Ok(Some(Object::list(Contents::Ordered(Vec::new())).into()));
                }
                let mut passed = vec![Argument::known(element)];
                passed.extend(matched.dots.clone());
                let returned =
                    self.many_times(|tracer| tracer.call_value(&function, &passed, caller, site))?;
                if name == "lapply" {
                    self.listing(&returned, &over)
                } else if self.domain.is_unclassed(&returned) && self.domain.is_inert(&returned) {
                    Value::plain()
                } else {
                    returned
                }
            }
            "structure" => return self.structure(arguments),
            "inherits" => {
                let matched = self.matched(&["x", "what", "which"], arguments);
                let value = given!(matched, "x", Value::unknown());
                let classes = given!(matched, "what", Value::unknown());
                if matched.given.contains_key("which") || matched.spread.is_some() {
                    return Ok(Some(Value::plain()));
                }
                self.inherits(&value, &classes)
            }
            "identical" => {
                let matched = self.matched(&["x", "y"], arguments);
                let left = given!(matched, "x", Value::unknown());
                let right = given!(matched, "y", Value::unknown());
                match self.are_identical(&left, &right) {
                    Some(answer) => Value::logical(answer),
                    None if [&left, &right]
                        .iter()
                        .all(|value| self.constants_of(value).is_some()) =>
                    {
                        return Ok(None);
                    }
                    None => Value::either(),
                }
            }
            "getOption" => {
                let matched = self.matched(&["x", "default"], arguments);
                let option = given!(matched, "x", Value::unknown());
                let default = match matched.given.get("default") {
                    Some(argument) => self.argument_value(&argument.clone())?,
                    None => Value::null(),
                };
                match option.only_strings() {
                    Some(options) => {
                        let mut value = Value::impossible();
                        for option in options {
                            let read = self.option(&option, &default)?;
                            value = self.domain.join(&value, &read);
                        }
                        value
                    }
                    None => Value::unknown(),
                }
            }
            "options" => self.set_options(arguments)?,
            "get" | "get0" | "exists" => return self.get(name, arguments, caller),
            "assign" => {
                let matched = self.matched(
                    &["x", "value", "pos", "envir", "inherits", "immediate"],
                    arguments,
                );
                let names = given!(matched, "x", Value::unknown());
                let value = given!(matched, "value", Value::unknown());
                let position = given!(matched, "pos", caller.into());
                let environment = given!(matched, "envir", position);
                let inherits = given!(matched, "inherits", Value::logical(false)).truth();
                if inherits.may_hold {
                    self.assign_where_already_bound(&names, &value, &environment)?;
                }
                if inherits.may_fail {
                    self.assign_by_name("assign", &names, &value, &environment)?;
                }
                value
            }
            "delayedAssign" => {
                let matched = self.matched(&["x", "value", "eval.env", "assign.env"], arguments);
                let names = given!(matched, "x", Value::unknown());
                let evaluated_in = given!(matched, "eval.env", caller.into());
                let assigned_in = given!(matched, "assign.env", caller.into());
                self.assign_later(&matched, &names, &evaluated_in, &assigned_in)?;
                Value::null()
            }
            "makeActiveBinding" => {
                let matched = self.matched(&["sym", "fun", "env"], arguments);
                let mut names = given!(matched, "sym", Value::unknown());
                let function = given!(matched, "fun", Value::unknown());
                let environment = given!(matched, "env", Value::unknown());
                if let [Part::Code(Code::Name(symbol))] = names.parts() {
                    names = Value::string(symbol.clone());
                }
                self.make_active_binding(&names, &function, &environment);
                Value::null()
            }
            "list2env" => {
                let matched = self.matched(&["x", "envir", "parent"], arguments);
                let list = given!(matched, "x", Value::unknown());
                let parent = given!(matched, "parent", caller.into());
                let environment = match self.given_value(&matched, "envir")? {
                    Some(environment) if environment.sole_constant().is_none() => environment,
                    _ => self.new_environment(&parent, site),
                };
                self.fill(name, &environment, &list)?;
                environment
            }
            "as.environment" if arguments.len() == 1 => {
                let value = self.argument_value(&arguments[0])?;
                if value.only_environments().is_some() || value.is_impossible() {
                    value
                } else if value
                    .parts()
                    .iter()
                    .all(|part| part.is_list() == Some(true))
                    && !value.may_be_anything()
                {
                    let empty = self.environments.at(Place::Empty, None);
                    let environment = self.new_environment(&empty.into(), site);
                    self.fill(name, &environment, &value)?;
                    environment
                } else if value.sole_constant().is_some_and(|place| {
                    place.attributes.is_empty() && is_first_on_the_search_path(&place.data)
                }) {
                    self.global().into()
                } else {
                    Value::unknown()
                }
            }
            "rm" => {
                self.remove(arguments, caller)?;
                Value::null()
            }
            "setHook" | "reg.finalizer" | "lockEnvironment" | "lockBinding" | "unlockBinding" => {
                self.argument_values(arguments)?;
                Value::null()
            }
            "registerS3method" | ".S3method" => {
                let matched = if name == ".S3method" {
                    self.matched(&["generic", "class", "method"], arguments)
                } else {
                    self.matched(&["genname", "class", "method", "envir"], arguments)
                };
                let generic = given!(
                    matched,
                    "genname",
                    given!(matched, "generic", Value::unknown())
                );
                let class = given!(matched, "class", Value::unknown());
                let method = given!(matched, "method", Value::unknown());
                let environment = given!(matched, "envir", caller.into());
                let environment = match environment.only_environments().as_deref() {
                    Some([only]) => *only,
                    _ => caller,
                };
                self.register_method(&generic, &class, &method, environment)?;
                method
            }
            "match.fun" => {
                let matched = self.matched(&["FUN", "descend"], arguments);
                let function = given!(matched, "FUN", Value::unknown());
                self.as_function(&function, caller)?
            }
            "match.arg" => {
                let matched = self.matched(&["arg", "choices", "several.ok"], arguments);
                let argument = given!(matched, "arg", Value::unknown());
                let choices = given!(matched, "choices", Value::impossible());
                let chosen = self.domain.join(&argument, &choices);
                if chosen.may_be_anything() {
                    Value::plain()
                } else {
                    let element = self.element(&chosen, None)?;
                    if element.only_constants().is_some() {
                        element
                    } else {
                        Value::plain()
                    }
                }
            }
            "do.call" => {
                let matched = self.matched(&["what", "args", "quote", "envir"], arguments);
                let function = given!(matched, "what", Value::unknown());
                let list = given!(
                    matched,
                    "args",
                    Object::list(Contents::Ordered(Vec::new())).into()
                );
                let environment = given!(matched, "envir", caller.into());
                self.do_call(&function, &list, &environment, caller, site)?
            }
            "Recall" => match self.frame_of(caller) {
                Some(frame) => {
                    let function = self.function_of(frame);
                    self.call_value(&function, arguments, caller, site)?
                }
                None => Value::unknown(),
            },
            "stopifnot" => {
                let values = self.argument_values(arguments)?;
                if values.iter().any(|value| {
                    value.is_impossible()
                        || value.truth()
                            == Truth {
                                may_hold: false,
                                may_fail: true,
                            }
                }) {
                    Value::impossible()
                } else {
                    Value::null()
                }
            }
            "force" | "identity" => match arguments.first() {
                Some(argument) => self.argument_value(argument)?,
                None => Value::impossible(),
            },
            _ => return Ok(None),
        };
        Ok(Some(value))
    }

    pub(super) fn many_times(
        &mut self,
        run: impl FnOnce(&mut Self) -> Traced<Value>,
    ) -> Traced<Value> {
        self.alternatives += 1;
        let result = run(self);
        self.alternatives -= 1;
        result
    }

    fn listing(&self, element: &Value, like: &Value) -> Value {
        let same_shape = match like.parts() {
            [Part::Object(object)] => match &object.contents {
                Contents::Ordered(elements) => Some(
                    elements
                        .iter()
                        .map(|(name, _)| (name.clone(), element.clone()))
                        .collect(),
                ),
                _ => None,
            },
            _ => None,
        };
        let contents = same_shape.map_or_else(
            || Contents::Mixed {
                fields: Default::default(),
                rest: element.clone(),
            },
            Contents::Ordered,
        );
        self.domain.settled(Object::list(contents))
    }

    fn as_list(&mut self, value: Value, caller: EnvironmentId, site: &Site) -> Traced<Value> {
        if value.may_be_anything() || !self.domain.is_unclassed(&value) {
            return self.call_installed(
                Owner::Base,
                &"as.list".into(),
                &[Argument::known(value)],
                caller,
                &site.within("as.list"),
                None,
            );
        }
        Ok(value)
    }

    pub(super) fn as_function(
        &mut self,
        value: &Value,
        environment: EnvironmentId,
    ) -> Traced<Value> {
        let mut functions = value.functions();
        for part in value.parts() {
            let name = match part {
                Part::Unfollowed => continue,
                Part::Constant(value) => match value.single_string() {
                    Some(name) => name.clone(),
                    None => continue,
                },
                Part::Code(Code::Name(name)) => name.clone(),
                Part::Plain | Part::Inert(_) | Part::Object(_) | Part::AnyCode => {
                    functions = Value::unknown();
                    continue;
                }
                _ => continue,
            };
            let found = self
                .lookup(environment, &name, true)?
                .unwrap_or_else(Value::unknown);
            functions = self.domain.join(&functions, &found);
        }
        Ok(functions)
    }

    fn function_of(&self, frame: super::environment::FrameId) -> Value {
        let frame = &self.frames[frame.0];
        match &frame.callee {
            Callee::Installed(owner, name) => Part::Installed(*owner, name.clone()).into(),
            Callee::Closure(code, environment) => Part::Function(Arc::new(super::value::Closure {
                code: Arc::clone(code),
                environment: *environment,
                label: frame.label.clone(),
                classes: Vec::new(),
                attributes: Value::impossible(),
            }))
            .into(),
            Callee::OnUnknown(_) => Value::unknown(),
        }
    }

    pub(super) fn environment_of(&mut self, function: &Value, caller: EnvironmentId) -> Value {
        let mut found = if function.may_be_anything() {
            Value::unknown()
        } else {
            Value::impossible()
        };
        for part in function.parts() {
            let environment = match part {
                Part::Constant(value) if value.data == ValueData::Null => Some(caller),
                Part::Function(closure) => Some(closure.environment),
                Part::Installed(owner, name) => match self.installed_function(*owner, name) {
                    Ok(Some(closure)) => Some(closure.environment),
                    _ => None,
                },
                Part::Inert(_) | Part::Object(_) => {
                    found = Value::unknown();
                    continue;
                }
                _ => None,
            };
            let value = environment.map_or_else(Value::null, Value::from);
            found = self.domain.join(&found, &value);
        }
        found
    }

    fn is_on_unknown(&self, frame: super::environment::FrameId) -> bool {
        matches!(self.frames[frame.0].callee, Callee::OnUnknown(_))
    }

    fn any_frame(&mut self) -> Value {
        if self.stack.iter().any(|frame| self.is_on_unknown(*frame)) {
            return Value::unknown();
        }
        let mut running = self.stack.iter().copied().collect::<BTreeSet<_>>();
        let mut unvisited = running.iter().copied().collect::<Vec<_>>();
        while let Some(frame) = unvisited.pop() {
            for caller in self.callers_of(frame) {
                if let Some(above) = self.frame_of(caller)
                    && running.insert(above)
                {
                    unvisited.push(above);
                }
            }
        }
        let running = running
            .into_iter()
            .map(|frame| Value::from(self.frames[frame.0].environment))
            .collect::<Vec<_>>();
        let outside = self.outside().into();
        let global = self.global().into();
        self.domain
            .join_all(running.into_iter().chain([outside, global]))
    }

    fn calling_frame(&mut self, count: &Value, caller: EnvironmentId) -> Value {
        let count = count.sole_constant().and_then(|value| match &value.data {
            ValueData::Integer(values) => values.first().copied().flatten(),
            ValueData::Double(values) => values
                .first()
                .map(|value| value.value())
                .filter(|value| (1.0..100.0).contains(value))
                .map(|value| value as i32),
            _ => None,
        });
        let Some(count) = count.filter(|count| *count > 0) else {
            return Value::unknown();
        };
        let mut environments = BTreeSet::from([caller]);
        for _ in 0..count {
            let mut callers = BTreeSet::new();
            for environment in environments {
                match self.frame_of(environment) {
                    Some(frame) if self.is_on_unknown(frame) => return Value::unknown(),
                    Some(frame) => callers.extend(self.callers_of(frame)),
                    None => {
                        callers.insert(self.global());
                    }
                }
            }
            environments = callers;
        }
        let shows_a_stand_in = environments.iter().any(|environment| {
            self.frame_of(*environment)
                .is_some_and(|frame| self.is_on_unknown(frame))
        });
        if shows_a_stand_in {
            return Value::unknown();
        }
        self.domain
            .join_all(environments.into_iter().map(Value::from))
    }

    pub(super) fn top_environment(&mut self, value: &Value) -> Value {
        let mut found = if value.may_be_anything() {
            Value::unknown()
        } else {
            Value::impossible()
        };
        for environment in value.environments() {
            let top = self
                .environments
                .ancestors(environment)
                .find(|environment| {
                    matches!(
                        *self.environments.place(*environment),
                        Place::Namespace(_)
                            | Place::Base
                            | Place::Global
                            | Place::Outside
                            | Place::CallersOf(_)
                    )
                });
            let top = match top {
                Some(top) => top,
                None => self.global(),
            };
            found = self.domain.join(&found, &top.into());
        }
        found
    }

    fn namespaces(&mut self, value: &Value) -> Traced<Value> {
        let environments = value.environments();
        let mut found = self
            .domain
            .join_all(environments.into_iter().map(Value::from));
        let Some(names) = names_in(value) else {
            self.report(Finding::UnknownCode("a package named by a variable".into()));
            return Ok(Value::unknown());
        };
        for name in names {
            let namespace = match self.owner_named(&name)? {
                Some(owner) => {
                    self.require_methods_of(owner)?;
                    self.namespace(owner).into()
                }
                None => Value::impossible(),
            };
            found = self.domain.join(&found, &namespace);
        }
        Ok(found)
    }

    fn can_load(&mut self, value: &Value) -> Traced<Value> {
        let Some(names) = names_in(value) else {
            self.report(Finding::UnknownCode("a package named by a variable".into()));
            return Ok(Value::either());
        };
        let mut found = Value::impossible();
        for name in names {
            let is_always_there = match self.owner_named(&name)? {
                Some(owner) => {
                    self.require_methods_of(owner)?;
                    self.is_always_loaded(owner)
                }
                None => false,
            };
            let value = if is_always_there {
                Value::logical(true)
            } else {
                Value::either()
            };
            found = self.domain.join(&found, &value);
        }
        Ok(found)
    }

    fn is_always_loaded(&self, owner: Owner) -> bool {
        match owner {
            Owner::Base => true,
            Owner::Package(package) => {
                package == self.hook || self.state.packages.name(package) == "methods"
            }
        }
    }

    fn is_loaded(&mut self, value: &Value) -> Value {
        let known = names_in(value).is_some_and(|names| {
            names.iter().all(|name| {
                matches!(self.owner_named(name), Ok(Some(owner)) if self.is_always_loaded(owner))
            })
        });
        if known {
            Value::logical(true)
        } else {
            Value::either()
        }
    }

    pub(super) fn namespace_name(&self, value: &Value) -> Value {
        let Some(environments) = value.only_environments() else {
            return Value::plain();
        };
        self.domain
            .join_all(environments.into_iter().map(|environment| {
                match *self.environments.place(environment) {
                    Place::Namespace(package) => {
                        let mut name =
                            KnownValue::string(self.package_name(Owner::Package(package)));
                        name.attributes.push((
                            "names".into(),
                            StoredValue::Known(KnownValue::string("name")),
                        ));
                        name.into()
                    }
                    Place::Base => Value::string("base"),
                    _ => Value::plain(),
                }
            }))
    }

    fn exported(&mut self, matched: &Matched, namespace: &str, name: &str) -> Traced<Value> {
        let namespace = self
            .given_value(matched, namespace)?
            .unwrap_or_else(Value::unknown);
        let names = self
            .given_value(matched, name)?
            .unwrap_or_else(Value::unknown);
        let namespaces = self.namespaces(&namespace)?;
        let (Some(names), Some(environments)) =
            (names.only_strings(), namespaces.only_environments())
        else {
            return Ok(Value::unknown());
        };
        let mut found = Value::impossible();
        for environment in environments {
            let owner = match *self.environments.place(environment) {
                Place::Namespace(package) => Owner::Package(package),
                Place::Base => Owner::Base,
                _ => return Ok(Value::unknown()),
            };
            for name in &names {
                if let Some(value) = self.exported_value(owner, name)? {
                    found = self.domain.join(&found, &value);
                }
            }
        }
        Ok(found)
    }

    fn with_handlers(
        &mut self,
        name: &str,
        arguments: &[Argument],
        caller: EnvironmentId,
        site: &Site,
    ) -> Traced<Value> {
        let is_expression = |argument: &Argument| {
            argument
                .name
                .as_ref()
                .is_none_or(|name| name.is_empty() || name == "expr")
        };
        let catches = matches!(name, "tryCatch" | "try");
        self.handlers += usize::from(catches);
        self.watchers += 1;
        self.alternatives += 1;
        let mut result = Value::impossible();
        let expressions = if name == "try" { 1 } else { usize::MAX };
        for argument in arguments
            .iter()
            .filter(|argument| is_expression(argument))
            .take(expressions)
        {
            let value = self.argument_value(argument)?;
            result = self.domain.join(&result, &value);
        }
        self.handlers -= usize::from(catches);
        self.watchers -= 1;
        if name == "try" {
            result = self.domain.join(
                &result,
                &Object {
                    classes: vec!["try-error".into()],
                    contents: Contents::Unlisted(Value::plain()),
                    attributes: Value::unknown(),
                }
                .into(),
            );
            self.alternatives -= 1;
            return Ok(result);
        }
        for (position, argument) in arguments.iter().enumerate() {
            if is_expression(argument)
                || argument.name.as_ref().is_some_and(|name| name == "finally")
            {
                continue;
            }
            let handler = self.argument_value(argument)?;
            let passed = if name == "withRestarts" {
                Argument::any_number_of(Value::unknown())
            } else {
                Argument::known(Value::unknown())
            };
            let value = self.call_value(
                &handler,
                &[passed],
                caller,
                &site.within(&format!("handler {position}")),
            )?;
            if name != "withCallingHandlers" {
                result = self.domain.join(&result, &value);
            }
        }
        self.alternatives -= 1;
        self.cleanups += 1;
        for argument in arguments {
            if name == "tryCatch" && argument.name.as_ref().is_some_and(|name| name == "finally") {
                self.argument_value(argument)?;
            }
        }
        self.cleanups -= 1;
        Ok(result)
    }

    fn structure(&mut self, arguments: &[Argument]) -> Traced<Option<Value>> {
        let matched = self.matched(&[".Data", "..."], arguments);
        let Some(mut value) = self.given_value(&matched, ".Data")? else {
            return Ok(Some(Value::impossible()));
        };
        for argument in &matched.dots {
            let given = self.argument_value(argument)?;
            if given.is_impossible() {
                return Ok(Some(given));
            }
            let name = argument.name.as_ref().map_or("", Atom::as_str);
            let name = if name == ".Names" { "names" } else { name };
            value = self.with_attribute(&value, name, &given);
        }
        if matched.spread.is_some() {
            value = Value::unknown();
        }
        Ok(Some(value))
    }

    pub(super) fn with_attribute(&mut self, value: &Value, name: &str, given: &Value) -> Value {
        match name {
            "class" => match class_vectors(given) {
                Some(vectors) => {
                    let mut result = Value::impossible();
                    for classes in vectors {
                        self.outside_classes_named += usize::from(classes.iter().any(|class| {
                            self.domain.0.contains(class) && !self.methods.may_come_from_base(class)
                        }));
                        let changed = self.with_classes(value, &classes);
                        result = self.domain.join(&result, &changed);
                    }
                    result
                }
                None => {
                    self.outside_classes_named += 1;
                    if self.domain.is_inert(value) {
                        Part::Inert(self.every_class.clone()).into()
                    } else {
                        Value::unknown()
                    }
                }
            },
            "names" => self.with_names(value, given),
            _ => {
                let mut result = if value.may_be_anything() {
                    Value::unknown()
                } else {
                    Value::impossible()
                };
                for part in value.parts() {
                    let changed = match part {
                        Part::Environment(environment) => {
                            self.environments
                                .hold_attribute(&self.domain, *environment, given);
                            part.clone().into()
                        }
                        Part::Function(closure) => {
                            let mut closure = super::value::Closure::clone(closure);
                            closure.attributes = self.domain.join(&closure.attributes, given);
                            Part::Function(Arc::new(closure)).into()
                        }
                        Part::Installed(owner, name) => {
                            match self.attributed(*owner, name, given) {
                                Some(value) => value,
                                None => Value::unknown(),
                            }
                        }
                        Part::Code(_) | Part::AnyCode => part.clone().into(),
                        Part::Unfollowed => Value::unfollowed(),
                        Part::RoutineAddress(_) => Value::unknown(),
                        Part::Inert(_) if !self.domain.is_inert(given) => Value::unknown(),
                        Part::Inert(_) => self.domain.join(&part.clone().into(), given),
                        Part::Constant(_) | Part::Plain | Part::Object(_) => {
                            let mut object = self.opened(part);
                            object.attributes = self.domain.join(&object.attributes, given);
                            object.into()
                        }
                    };
                    result = self.domain.join(&result, &changed);
                }
                result
            }
        }
    }

    fn attributed(&mut self, owner: Owner, name: &BindingName, given: &Value) -> Option<Value> {
        let closure = self.installed_function(owner, name).ok()??;
        let mut closure = super::value::Closure::clone(&closure);
        closure.attributes = self.domain.join(&closure.attributes, given);
        Some(Part::Function(Arc::new(closure)).into())
    }

    fn with_names(&self, value: &Value, given: &Value) -> Value {
        let names = given.sole_constant().and_then(|names| match &names.data {
            ValueData::Character(names) => Some(names.clone()),
            ValueData::Null => Some(Vec::new()),
            _ => None,
        });
        let mut result = if value.may_be_anything() {
            Value::unknown()
        } else {
            Value::impossible()
        };
        for part in value.parts() {
            let changed = match part {
                Part::Constant(_) | Part::Plain | Part::Object(_) => {
                    let mut object = self.opened(part);
                    object.contents = match (&object.contents, &names) {
                        (Contents::Ordered(elements), Some(names)) => Contents::Ordered(
                            elements
                                .iter()
                                .enumerate()
                                .map(|(position, (_, value))| {
                                    let name = names
                                        .get(position)
                                        .cloned()
                                        .flatten()
                                        .filter(|name| !name.is_empty());
                                    (name, value.clone())
                                })
                                .collect(),
                        ),
                        (contents, _) => {
                            let held = self.domain.join_all(contents.values().into_iter().cloned());
                            match contents {
                                Contents::Unlisted(_) => Contents::Unlisted(held),
                                _ => Contents::Mixed {
                                    fields: Default::default(),
                                    rest: held,
                                },
                            }
                        }
                    };
                    object.into()
                }
                _ => part.clone().into(),
            };
            result = self.domain.join(&result, &changed);
        }
        result
    }

    pub(super) fn opened(&self, part: &Part) -> Object {
        match part {
            Part::Object(object) => Object::clone(object),
            Part::Constant(value) => {
                let classes = value.classes().unwrap_or_default();
                let mut attributes = Value::impossible();
                for (name, attribute) in &value.attributes {
                    if name != "class" && name != "names" {
                        attributes = self.domain.join(&attributes, &evaluated(attribute));
                    }
                }
                let contents = match &value.data {
                    ValueData::List(_) => Contents::Ordered(self.elements_of_constant(value)),
                    _ => Contents::Unlisted(Value::plain()),
                };
                Object {
                    classes,
                    contents,
                    attributes,
                }
            }
            _ => Object::holding(Vec::new(), part.clone().into()),
        }
    }

    pub(super) fn with_classes(&mut self, value: &Value, classes: &[ClassName]) -> Value {
        if value.may_be_anything() {
            return if classes.is_empty() {
                Value::unknown()
            } else {
                Object::holding(classes.to_vec(), Value::unknown()).into()
            };
        }
        let mut result = Value::impossible();
        for part in value.parts() {
            let changed = match part {
                Part::Constant(constant)
                    if classes.is_empty() && constant.attribute("class").is_none() =>
                {
                    part.clone().into()
                }
                Part::Plain if classes.is_empty() => Value::plain(),
                Part::Constant(_) | Part::Plain | Part::Object(_) => {
                    let mut object = self.opened(part);
                    object.classes = classes.to_vec();
                    object.into()
                }
                Part::Unfollowed => Value::unfollowed(),
                Part::RoutineAddress(_) => Value::unknown(),
                Part::Inert(_) if classes.is_empty() => part.clone().into(),
                Part::Inert(_) => Object::holding(classes.to_vec(), part.clone().into()).into(),
                Part::Environment(environment) => {
                    if !classes.is_empty() {
                        self.environments.add_class(*environment, classes.to_vec());
                    }
                    part.clone().into()
                }
                Part::Function(closure) => {
                    let mut closure = super::value::Closure::clone(closure);
                    closure.classes = classes.to_vec();
                    Part::Function(Arc::new(closure)).into()
                }
                Part::Installed(owner, name) => match self.installed_function(*owner, name) {
                    Ok(Some(closure)) => {
                        let mut closure = super::value::Closure::clone(&closure);
                        closure.classes = classes.to_vec();
                        Part::Function(Arc::new(closure)).into()
                    }
                    _ => Value::unknown(),
                },
                Part::Code(_) | Part::AnyCode if classes.is_empty() => part.clone().into(),
                Part::Code(_) | Part::AnyCode => {
                    Object::holding(classes.to_vec(), part.clone().into()).into()
                }
            };
            result = self.domain.join(&result, &changed);
        }
        result
    }

    fn inherits(&mut self, value: &Value, wanted: &Value) -> Value {
        use super::dispatch::Classes;
        let Some(vectors) = class_vectors(wanted) else {
            return Value::either();
        };
        let mut truth = Truth {
            may_hold: value.may_be_anything(),
            may_fail: value.may_be_anything(),
        };
        for part in value.parts() {
            for classes in self.dispatch_classes(part, true) {
                for wanted in &vectors {
                    match &classes {
                        Classes::Exactly(classes) => {
                            let holds = wanted.iter().any(|class| classes.contains(class));
                            truth.may_hold |= holds;
                            truth.may_fail |= !holds;
                        }
                        Classes::Among(among) => {
                            truth.may_fail = true;
                            truth.may_hold |= wanted.iter().any(|class| {
                                among.contains(class)
                                    || (matches!(part, Part::Inert(_))
                                        && self.methods.may_come_from_base(class))
                                    || (matches!(part, Part::Inert(_))
                                        && !self.domain.0.contains(class))
                            });
                        }
                        Classes::Any => {
                            truth.may_hold = true;
                            truth.may_fail = true;
                        }
                    }
                }
            }
        }
        truth.into()
    }

    fn are_identical(&self, left: &Value, right: &Value) -> Option<bool> {
        if left.may_be_anything() || right.may_be_anything() {
            return None;
        }
        let ([left], [right]) = (left.parts(), right.parts()) else {
            return None;
        };
        let is_unique = |environment: EnvironmentId| {
            matches!(
                *self.environments.place(environment),
                Place::Namespace(_)
                    | Place::Base
                    | Place::Global
                    | Place::Empty
                    | Place::Private(..)
            )
        };
        match (left, right) {
            (Part::Environment(left), Part::Environment(right))
                if is_unique(*left) && is_unique(*right) =>
            {
                Some(left == right)
            }
            (Part::Environment(environment), other) | (other, Part::Environment(environment)) => {
                (is_unique(*environment)
                    && !matches!(
                        other,
                        Part::Environment(_) | Part::Inert(_) | Part::Object(_)
                    ))
                .then_some(false)
            }
            (Part::Installed(left_owner, left), Part::Installed(right_owner, right)) => {
                ((left_owner, left) == (right_owner, right)).then_some(true)
            }
            (Part::Code(Code::Name(left)), Part::Code(Code::Name(right))) => Some(left == right),
            (Part::Code(Code::Name(_)), Part::Constant(_))
            | (Part::Constant(_), Part::Code(Code::Name(_))) => Some(false),
            (Part::Function(_) | Part::Installed(..), Part::Constant(_) | Part::Plain)
            | (Part::Constant(_) | Part::Plain, Part::Function(_) | Part::Installed(..)) => {
                Some(false)
            }
            _ => None,
        }
    }

    fn option(&mut self, name: &Atom, default: &Value) -> Traced<Value> {
        if self.any_option_may_be_set {
            return Ok(Value::unknown());
        }
        let clean = match self.clean_options()?.get(name) {
            Some(value) => value.clone(),
            None => default.clone(),
        };
        Ok(match self.options.get(name) {
            Some(set) => self.domain.join(&clean, set),
            None => clean,
        })
    }

    fn set_option(&mut self, name: &Atom, value: &Value) -> Traced<Value> {
        let is_one_constant = value
            .sole_constant()
            .is_some_and(|value| self.domain.is_inert(&KnownValue::clone(value).into()));
        if !is_one_constant {
            self.report(Finding::Effect("options".into()));
        }
        let before = self.option(name, &Value::null())?;
        let known = self.options.get(name).cloned().unwrap_or_default();
        let joined = self.domain.join(&known, value);
        if !joined.is_same_as(&known) {
            self.options.insert(name.clone(), joined);
            self.everything_changed();
        }
        Ok(before)
    }

    fn set_options(&mut self, arguments: &[Argument]) -> Traced<Value> {
        let mut before = Vec::new();
        for argument in arguments {
            let value = self.argument_value(argument)?;
            if value.is_impossible() {
                return Ok(value);
            }
            let spread = matches!(argument.content, Content::AnyNumberOf(_));
            if let Some(name) = argument
                .name
                .as_ref()
                .filter(|name| !name.is_empty() && !spread)
            {
                let old = self.set_option(name, &value)?;
                before.push((Some(name.clone()), old));
                continue;
            }
            if let Some(names) = names_in(&value).filter(|_| !spread) {
                for name in names {
                    let old = self.option(&name, &Value::null())?;
                    before.push((Some(name), old));
                }
                continue;
            }
            let mut is_known = !value.may_be_anything() && !spread;
            for part in value.parts() {
                let elements = match part {
                    Part::Constant(value) if value.data == ValueData::Null => Vec::new(),
                    Part::Constant(value) if matches!(value.data, ValueData::List(_)) => {
                        self.elements_of_constant(value)
                    }
                    Part::Object(object) => match &object.contents {
                        Contents::Ordered(elements) => elements.clone(),
                        _ => {
                            is_known = false;
                            continue;
                        }
                    },
                    _ => {
                        is_known = false;
                        continue;
                    }
                };
                for (name, value) in elements {
                    match name {
                        Some(name) => {
                            let old = self.set_option(&name, &value)?;
                            before.push((Some(name), old));
                        }
                        None => is_known = false,
                    }
                }
            }
            if !is_known {
                self.report(Finding::Effect("options".into()));
                if !self.any_option_may_be_set {
                    self.any_option_may_be_set = true;
                    self.everything_changed();
                }
                return Ok(Value::unknown());
            }
        }
        if arguments.is_empty() {
            return Ok(Value::unknown());
        }
        Ok(self.domain.settled(Object::list(Contents::Ordered(before))))
    }

    fn get(
        &mut self,
        name: &str,
        arguments: &[Argument],
        caller: EnvironmentId,
    ) -> Traced<Option<Value>> {
        let formals: &[&str] = match name {
            "get" => &["x", "pos", "envir", "mode", "inherits"],
            "get0" => &["x", "envir", "mode", "inherits", "ifnotfound"],
            _ => &["x", "where", "envir", "frame", "mode", "inherits"],
        };
        let matched = self.matched(formals, arguments);
        let names = self
            .given_value(&matched, "x")?
            .unwrap_or_else(Value::unknown);
        let mut held_in: Value = caller.into();
        for formal in ["pos", "where", "envir"] {
            if formals.contains(&formal)
                && let Some(value) = self.given_value(&matched, formal)?
            {
                held_in = value;
            }
        }
        if names.is_impossible() || held_in.is_impossible() {
            return Ok(Some(Value::impossible()));
        }
        let inherits = match self.given_value(&matched, "inherits")? {
            Some(value) => value.truth(),
            None => Truth {
                may_hold: true,
                may_fail: false,
            },
        };
        let only_functions = match self.given_value(&matched, "mode")? {
            Some(mode) => mode
                .only_strings()
                .is_some_and(|modes| modes == ["function"]),
            None => false,
        };
        let absent = match name {
            "get0" => match self.given_value(&matched, "ifnotfound")? {
                Some(value) => value,
                None => Value::null(),
            },
            _ => Value::impossible(),
        };
        let (Some(names), Some(environments)) = (names.only_strings(), held_in.only_environments())
        else {
            return Ok(Some(if name == "exists" {
                Value::either()
            } else {
                Value::unknown()
            }));
        };
        let mut result = Value::impossible();
        for wanted in &names {
            for environment in &environments {
                let mut ways = Vec::new();
                if inherits.may_hold {
                    ways.push(self.lookup(*environment, wanted, only_functions)?);
                }
                if inherits.may_fail {
                    let own = self.own_value(*environment, wanted)?;
                    ways.push(if only_functions {
                        own.map(|value| value.functions())
                            .filter(|value| !value.is_impossible())
                    } else {
                        own
                    });
                }
                let is_certain = self.is_certain(*environment, wanted);
                for way in ways {
                    let value = match (name, way) {
                        ("exists", Some(value)) if is_certain && !value.may_be_anything() => {
                            Value::logical(true)
                        }
                        ("exists", Some(_)) => Value::either(),
                        ("exists", None) => Value::logical(false),
                        (_, Some(value)) if is_certain && !value.may_be_anything() => value,
                        (_, Some(value)) => self.domain.join(&value, &absent),
                        (_, None) => absent.clone(),
                    };
                    result = self.domain.join(&result, &value);
                }
            }
        }
        Ok(Some(result))
    }

    pub(super) fn assign_by_name(
        &mut self,
        operation: &str,
        names: &Value,
        value: &Value,
        environment: &Value,
    ) -> Traced<()> {
        let environments = environment.environments();
        if environment.only_environments().is_none() {
            self.report_about(
                environment,
                Finding::UnknownCode(format!("{operation}() into an unknown environment").into()),
            );
        }
        for environment in environments {
            match names.only_strings() {
                Some(names) => {
                    for name in names {
                        self.assign_with(operation, environment, &name, value)?;
                    }
                }
                None if names.is_unfollowed() => {
                    self.leave_unreported(Finding::UnknownCode(operation.into()));
                }
                None => {
                    if self.environments.place(environment).is_unknown() {
                        self.report(Finding::UnknownCode(
                            format!("{operation} into an unknown environment").into(),
                        ));
                        continue;
                    }
                    for name in self.environments.computed_names(environment) {
                        self.run_active_binding(
                            environment,
                            &name,
                            &[Argument::known(value.clone())],
                        )?;
                    }
                    self.environments
                        .assign_under_unknown_name(&self.domain, environment, value);
                    if matches!(
                        *self.environments.place(environment),
                        Place::Global | Place::Base
                    ) {
                        self.report(Finding::Effect(operation.into()));
                    }
                }
            }
        }
        Ok(())
    }

    fn assign_where_already_bound(
        &mut self,
        names: &Value,
        value: &Value,
        environment: &Value,
    ) -> Traced<()> {
        let (Some(names), Some(starts)) = (names.only_strings(), environment.only_environments())
        else {
            self.report(Finding::UnknownCode("assign(inherits = TRUE)".into()));
            return Ok(());
        };
        for start in starts {
            for name in &names {
                self.assign_where_bound(Some(start), name, value)?;
            }
        }
        Ok(())
    }

    fn make_active_binding(&mut self, names: &Value, function: &Value, environment: &Value) {
        let (Some(names), Some(environments)) =
            (names.only_strings(), environment.only_environments())
        else {
            self.report(Finding::UnknownCode("makeActiveBinding()".into()));
            return;
        };
        for environment in environments {
            match *self.environments.place(environment) {
                Place::Outside | Place::CallersOf(_) => {
                    self.report(Finding::UnknownCode("makeActiveBinding()".into()));
                    continue;
                }
                Place::Global | Place::Base => {
                    self.report(Finding::Effect("makeActiveBinding".into()));
                }
                _ => {}
            }
            for name in &names {
                self.environments
                    .compute(&self.domain, environment, name, function);
            }
        }
    }

    fn assign_later(
        &mut self,
        matched: &Matched,
        names: &Value,
        evaluated_in: &Value,
        assigned_in: &Value,
    ) -> Traced<()> {
        let (Some(names), Some(evaluated_in), Some(assigned_in)) = (
            names.only_strings(),
            evaluated_in.only_environments(),
            assigned_in.only_environments(),
        ) else {
            self.report(Finding::UnknownCode("delayedAssign()".into()));
            return Ok(());
        };
        let Some(argument) = matched.given.get("value") else {
            return Ok(());
        };
        for assigned in &assigned_in {
            if matches!(
                *self.environments.place(*assigned),
                Place::Global | Place::Base
            ) {
                self.report(Finding::Effect("delayedAssign".into()));
            }
            for name in &names {
                self.environments.share(*assigned, name);
                match &argument.content {
                    Content::Waiting(promise) => {
                        for environment in &evaluated_in {
                            self.environments.bind_later(
                                *assigned,
                                name,
                                Arc::new(Promise {
                                    code: promise.code.clone(),
                                    environment: *environment,
                                    frame: self.frame_of(*environment),
                                }),
                            );
                        }
                    }
                    _ => {
                        let value = self.argument_value(argument)?;
                        self.assign_with("delayedAssign", *assigned, name, &value)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn remove(&mut self, arguments: &[Argument], caller: EnvironmentId) -> Traced<()> {
        let mut environment: Value = caller.into();
        let mut names = Vec::new();
        let mut is_known = true;
        let mut removes_any_name = false;
        for argument in arguments {
            match argument.name.as_ref().map(Atom::as_str) {
                Some("envir") => environment = self.argument_value(argument)?,
                Some("list") => match self.argument_value(argument)?.only_strings() {
                    Some(list) => names.extend(list),
                    None => removes_any_name = true,
                },
                Some("inherits") => is_known = false,
                _ => match self.code_of(argument) {
                    Some(Code::Name(name) | Code::Character(Some(name))) => names.push(name),
                    _ => is_known = false,
                },
            }
        }
        let environments = environment.only_environments();
        if !is_known || environments.is_none() {
            self.report_about(&environment, Finding::UnknownCode("rm()".into()));
        }
        for environment in environments.unwrap_or_default() {
            match *self.environments.place(environment) {
                Place::Global | Place::Base => self.report(Finding::Effect("rm".into())),
                Place::Outside | Place::CallersOf(_) => self.report(Finding::UnknownCode(
                    "rm() in an unknown environment".into(),
                )),
                _ => {}
            }
            if removes_any_name {
                match self.names_bound_in(environment) {
                    Some(names) => {
                        for name in names {
                            self.environments.remove(environment, &name);
                        }
                    }
                    None => self.report(Finding::UnknownCode("rm()".into())),
                }
            }
            for name in &names {
                self.environments.remove(environment, name);
            }
        }
        Ok(())
    }

    pub(super) fn new_environment(&mut self, parent: &Value, site: &Site) -> Value {
        let parents = parent.environments();
        let [parent] = parents.as_slice() else {
            return Value::unknown();
        };
        let frame = self
            .frame
            .unwrap_or(super::environment::FrameId(usize::MAX));
        self.environments
            .at(
                Place::Created(frame, site.span.clone(), site.detail.clone()),
                Some(*parent),
            )
            .into()
    }

    pub(super) fn fill(
        &mut self,
        operation: &str,
        environment: &Value,
        list: &Value,
    ) -> Traced<()> {
        for environment in environment.environments() {
            if list.may_be_anything() {
                self.environments
                    .open(environment, Openness::MayHoldAnything);
            }
            for part in list.parts() {
                let contents = match part {
                    Part::Constant(value) if matches!(value.data, ValueData::List(_)) => {
                        Contents::Ordered(self.elements_of_constant(value))
                    }
                    Part::Object(object) => object.contents.clone(),
                    Part::Constant(value) if value.data == ValueData::Null => continue,
                    _ => {
                        self.environments
                            .open(environment, Openness::MayHoldAnything);
                        continue;
                    }
                };
                let (fields, rest) = self.domain.fields(&contents);
                for (name, value) in fields {
                    self.assign_with(operation, environment, &name, &value)?;
                }
                if !rest.is_impossible() {
                    self.environments
                        .open(environment, Openness::MayHoldAnything);
                }
            }
        }
        Ok(())
    }

    pub(super) fn do_call(
        &mut self,
        function: &Value,
        list: &Value,
        environment: &Value,
        caller: EnvironmentId,
        site: &Site,
    ) -> Traced<Value> {
        let environment = match environment.only_environments().as_deref() {
            Some([only]) => *only,
            _ => caller,
        };
        let function = self.as_function(function, environment)?;
        let mut result = Value::impossible();
        for arguments in self.list_arguments(list, environment) {
            let value = self.call_value(&function, &arguments, environment, site)?;
            result = self.domain.join(&result, &value);
        }
        Ok(result)
    }

    pub(super) fn evaluate_value(
        &mut self,
        code: &Value,
        environment: &Value,
        enclosure: &Value,
        site: &Site,
    ) -> Traced<Value> {
        if !environment.may_be_anything() {
            return self.evaluate_value_in(code, environment, enclosure, site);
        }
        let followed = self.followed_cleanly(|tracer| {
            tracer.evaluate_value_in(code, environment, enclosure, site)
        })?;
        Ok(match followed {
            Some(value) => value,
            None => {
                self.report(Finding::UnknownCode(
                    "eval() in an unknown environment".into(),
                ));
                self.unfollowed()
            }
        })
    }

    fn evaluate_value_in(
        &mut self,
        code: &Value,
        environment: &Value,
        enclosure: &Value,
        site: &Site,
    ) -> Traced<Value> {
        let mut environments = environment.environments();
        let holds_data = environment
            .parts()
            .iter()
            .any(|part| !matches!(part, Part::Environment(_)));
        if environment.may_be_anything() {
            environments.push(self.outside());
        } else if holds_data {
            let outside = self.outside();
            let parent = match enclosure.only_environments().as_deref() {
                Some([only]) => *only,
                _ => outside,
            };
            let made = self.new_environment(&parent.into(), &site.within("data"));
            let data = environment.without_environments();
            self.fill("eval", &made, &data)?;
            environments.extend(made.environments());
        }
        for environment in &environments {
            if let Some(flow) = &mut self.environments.get_mut(*environment).flow {
                flow.promises_running += 1;
            }
        }
        let mut result = Value::impossible();
        let mut failure = None;
        if environment.is_unfollowed() || code.is_unfollowed() {
            self.leave_unreported(Finding::UnknownCode("eval()".into()));
            result = Value::unfollowed();
        }
        if code.may_be_anything() {
            self.report(Finding::UnknownCode("eval()".into()));
            result = self.unfollowed();
        }
        'parts: for part in code.parts() {
            let codes = match part {
                Part::Code(code) => vec![code.clone()],
                Part::Object(object) => match &object.contents {
                    Contents::Ordered(elements)
                        if object.classes.is_empty() && !elements.is_empty() =>
                    {
                        let codes = elements
                            .iter()
                            .map(|(_, value)| super::evaluate::code_held_by(value))
                            .collect::<Option<Vec<_>>>();
                        match codes {
                            Some(codes) => codes,
                            None => {
                                result = self.domain.join(&result, &part.clone().into());
                                continue;
                            }
                        }
                    }
                    _ => {
                        self.report(Finding::UnknownCode("eval()".into()));
                        let value = self.unfollowed();
                        result = self.domain.join(&result, &value);
                        continue;
                    }
                },
                Part::Inert(_) | Part::AnyCode => {
                    self.report(Finding::UnknownCode("eval()".into()));
                    let value = self.unfollowed();
                    result = self.domain.join(&result, &value);
                    continue;
                }
                _ => {
                    result = self.domain.join(&result, &part.clone().into());
                    continue;
                }
            };
            for environment in &environments {
                let mut value = Value::null();
                for code in &codes {
                    match self.evaluate(code, *environment) {
                        Ok(evaluated) => value = evaluated,
                        Err(stop) => {
                            failure = Some(stop);
                            break 'parts;
                        }
                    }
                    if value.is_impossible() {
                        break;
                    }
                }
                result = self.domain.join(&result, &value);
            }
        }
        for environment in &environments {
            if let Some(flow) = &mut self.environments.get_mut(*environment).flow {
                flow.promises_running -= 1;
            }
        }
        match failure {
            Some(stop) => Err(stop),
            None => Ok(result),
        }
    }

    pub(super) fn elements_of_constant(&self, value: &KnownValue) -> Vec<(Option<Atom>, Value)> {
        let names = value
            .attribute("names")
            .and_then(StoredValue::known)
            .and_then(|names| match &names.data {
                ValueData::Character(names) => Some(names.as_slice()),
                _ => None,
            })
            .unwrap_or_default();
        let name = |position: usize| {
            names
                .get(position)
                .cloned()
                .flatten()
                .filter(|name| !name.is_empty())
        };
        let elements: Vec<Value> = match &value.data {
            ValueData::List(elements) => elements.iter().map(evaluated).collect(),
            ValueData::Logical(values) => values
                .iter()
                .map(|value| KnownValue::plain(ValueData::Logical(vec![*value])).into())
                .collect(),
            ValueData::Integer(values) => values
                .iter()
                .map(|value| KnownValue::plain(ValueData::Integer(vec![*value])).into())
                .collect(),
            ValueData::Double(values) => values
                .iter()
                .map(|value| KnownValue::plain(ValueData::Double(vec![*value])).into())
                .collect(),
            ValueData::Character(values) => values
                .iter()
                .map(|value| KnownValue::plain(ValueData::Character(vec![value.clone()])).into())
                .collect(),
            _ => Vec::new(),
        };
        elements
            .into_iter()
            .enumerate()
            .map(|(position, value)| (name(position), value))
            .collect()
    }
}

pub(super) fn evaluated(value: &StoredValue) -> Value {
    let Some(known) = value.known() else {
        return Value::unknown();
    };
    match &known.data {
        ValueData::UnsentVector if known.attributes.is_empty() => Value::plain(),
        ValueData::UnsentVector => match known.classes() {
            Some(classes) => Object::holding(classes, Value::plain()).into(),
            None => Value::unknown(),
        },
        ValueData::Symbol(name) => quoted(&Code::Name(name.clone())),
        ValueData::Code(_)
        | ValueData::Function(_)
        | ValueData::Primitive(_)
        | ValueData::Environment(_) => Value::unknown(),
        _ => known.clone().into(),
    }
}

pub(super) fn integer(value: i32) -> Value {
    KnownValue::plain(ValueData::Integer(vec![Some(value)])).into()
}

fn is_first_on_the_search_path(place: &ValueData) -> bool {
    match place {
        ValueData::Integer(values) => values.as_slice() == [Some(1)],
        ValueData::Double(values) => matches!(values.as_slice(), [value] if value.value() == 1.0),
        ValueData::Character(values) => {
            matches!(values.as_slice(), [Some(name)] if *name == ".GlobalEnv")
        }
        _ => false,
    }
}

pub(super) fn names_in(value: &Value) -> Option<Vec<Atom>> {
    let mut names = Vec::new();
    if value.may_be_anything() {
        return None;
    }
    for part in value.parts() {
        match part {
            Part::Constant(value) => match &value.data {
                ValueData::Character(strings) => {
                    names.extend(strings.iter().cloned().collect::<Option<Vec<_>>>()?);
                }
                _ => return None,
            },
            Part::Code(Code::Name(name)) => names.push(name.clone()),
            Part::Environment(_) => {}
            _ => return None,
        }
    }
    Some(names)
}

pub(super) fn class_vectors(value: &Value) -> Option<Vec<Vec<ClassName>>> {
    value
        .only_constants()?
        .into_iter()
        .map(|value| match &value.data {
            ValueData::Null => Some(Vec::new()),
            ValueData::Character(classes) => classes
                .iter()
                .map(|class| Some(ClassName::from(class.as_ref()?.as_str())))
                .collect(),
            _ => None,
        })
        .collect()
}
