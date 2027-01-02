use super::base::{evaluated, integer, names_in};
use super::call::Site;
use super::dispatch::{Fallback, Generic};
use super::environment::{Argument, EnvironmentId, Openness, Place};
use super::evaluate::{code_held_by, quoted};
use super::value::{Closure, Contents, Object, Owner, Part, Truth, Value};
use super::{Cover, Finding, Traced, Tracer};
use crate::package::{Atom, BaseFunctionKind, KnownValue, PackageProvider, ValueData};
use crate::syntax::code::{Code, CodeArgument, CodeCall};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

const ANSWERS_WITH_BASE_DATA: [&str; 13] = [
    "...elt",
    "Date2POSIXlt",
    "POSIXlt2Date",
    "balancePOSIXlt",
    "unCfillPOSIXlt",
    "as.POSIXct",
    "as.POSIXlt",
    "format.POSIXlt",
    "stderr",
    "stdin",
    "stdout",
    "strptime",
    "unique",
];
const KEEPS_ATTRIBUTES: [&str; 8] = [
    "storage.mode<-",
    ":",
    "names",
    "rep.int",
    "rep_len",
    "is.atomic",
    "cbind",
    "rbind",
];
const ANSWERS_WITH_PLAIN_DATA: [&str; 153] = [
    "R.home",
    "Encoding",
    "Sys.getenv",
    "Sys.getpid",
    "Sys.info",
    "Sys.sleep",
    "Version",
    "aperm",
    "all.names",
    "any",
    "all",
    "anyDuplicated",
    "anyNA",
    "array",
    "attrgets",
    "basename",
    "bindingIsActive",
    "bindingIsLocked",
    "bitwiseAnd",
    "bitwiseOr",
    "charToRaw",
    "charmatch",
    "chartr",
    "col",
    "commandArgs",
    "compareNumericVersion",
    "crossprod",
    "date",
    "deparse",
    "diag",
    "dim",
    "dir.exists",
    "dirname",
    "drop",
    "duplicated",
    "eSoftVersion",
    "encodeString",
    "endsWith",
    "environmentIsLocked",
    "environmentName",
    "exists",
    "file.access",
    "file.exists",
    "file.info",
    "file.path",
    "findInterval",
    "format",
    "formatC",
    "getwd",
    "gettext",
    "gregexpr",
    "grep",
    "grepl",
    "gsub",
    "iconv",
    "identical",
    "inherits",
    "intToUtf8",
    "is.array",
    "is.builtin.internal",
    "is.call",
    "is.character",
    "is.complex",
    "is.double",
    "is.expression",
    "is.finite",
    "is.infinite",
    "is.integer",
    "is.language",
    "is.logical",
    "is.matrix",
    "is.na",
    "is.name",
    "is.nan",
    "is.numeric",
    "is.object",
    "is.pairlist",
    "is.raw",
    "is.recursive",
    "is.single",
    "is.symbol",
    "is.unsorted",
    "is.vector",
    "isNamespaceEnv",
    "isRegisteredNamespace",
    "isS4",
    "isatty",
    "islistfactor",
    "length",
    "lengths",
    "list.files",
    "ls",
    "machine",
    "make.names",
    "make.unique",
    "match",
    "matrix",
    "max",
    "max.col",
    "merge",
    "min",
    "nchar",
    "ngettext",
    "normalizePath",
    "nzchar",
    "order",
    "paste",
    "paste0",
    "path.expand",
    "pmatch",
    "prettyNum",
    "prod",
    "psort",
    "radixsort",
    "range",
    "rank",
    "rawToChar",
    "regexpr",
    "row",
    "rowSums",
    "search",
    "seq_along",
    "seq_len",
    "setEncoding",
    "shortRowNames",
    "sink.number",
    "sort",
    "sorted_fpass",
    "split",
    "sprintf",
    "startsWith",
    "strrep",
    "strsplit",
    "strtoi",
    "strtrim",
    "sub",
    "substr",
    "sum",
    "t.default",
    "tabulate",
    "tempdir",
    "tempfile",
    "tolower",
    "toupper",
    "trunc",
    "typeof",
    "unlink",
    "utf8ToInt",
    "validUTF8",
    "vector",
    "which",
    "which.max",
    "which.min",
];

impl<P: PackageProvider> Tracer<'_, P> {
    fn unless_already_reported(&mut self, value: Value, given: &[Value], name: &str) -> Value {
        if value.may_be_anything() && given.iter().any(Value::holds_unfollowed) {
            self.leave_unreported(Finding::UnknownFunction(name.into()));
            Value::unfollowed()
        } else {
            value
        }
    }

    pub(super) fn internal(
        &mut self,
        name: &str,
        arguments: &[Argument],
        environment: EnvironmentId,
        site: &Site,
    ) -> Traced<Value> {
        let values = self.argument_values(arguments)?;
        let value = self.internal_given(name, arguments, &values, environment, site)?;
        Ok(self.unless_already_reported(value, &values, name))
    }

    fn internal_given(
        &mut self,
        name: &str,
        arguments: &[Argument],
        values: &[Value],
        environment: EnvironmentId,
        site: &Site,
    ) -> Traced<Value> {
        if values.iter().any(Value::is_impossible) && name != "delayedAssign" {
            return Ok(Value::impossible());
        }
        if let Some(answer) = self.constant_call(BaseFunctionKind::Internal, name, arguments)? {
            return Ok(answer);
        }
        let value = |position: usize| values.get(position).cloned().unwrap_or_default();
        if name == "lapply" {
            let more = self.dots(environment);
            let applied = self.each_applied(&value(1), &value(0), &more, environment, site)?;
            if let Some(applied) = applied {
                return Ok(applied);
            }
        }
        Ok(match name {
            "lapply" | "vapply" => {
                let mut passed = vec![Argument::known(self.element(&value(0), None)?)];
                passed.extend(self.dots(environment));
                let returned = self.many_times(|tracer| {
                    tracer.call_value(&value(1), &passed, environment, site)
                })?;
                if name == "vapply" && self.domain.is_inert(&returned) {
                    Value::plain()
                } else {
                    unordered(returned)
                }
            }
            "mapply" => {
                let mut passed = Vec::new();
                for part in value(1).parts() {
                    let elements = match part {
                        Part::Object(object) => match &object.contents {
                            Contents::Ordered(elements) => Some(elements.clone()),
                            _ => None,
                        },
                        Part::Constant(list) => Some(self.elements_of_constant(list)),
                        _ => None,
                    };
                    match elements {
                        Some(elements) if value(1).parts().len() == 1 => {
                            for (name, value) in elements {
                                let element = self.element(&value, None)?;
                                passed.push(Argument {
                                    name,
                                    ..Argument::known(element)
                                });
                            }
                        }
                        _ => {
                            let held = self.element(&part.clone().into(), None)?;
                            let element = self.element(&held, None)?;
                            passed.push(Argument::any_number_of(element));
                        }
                    }
                }
                if value(1).may_be_anything() {
                    passed.push(Argument::any_number_of(Value::unknown()));
                }
                for more in self.list_arguments(&value(2), environment) {
                    passed.extend(more);
                }
                let returned = self.many_times(|tracer| {
                    tracer.call_value(&value(0), &passed, environment, site)
                })?;
                unordered(returned)
            }
            "eapply" => {
                let held = self.element(&value(0), None)?;
                let mut passed = vec![Argument::known(held)];
                passed.extend(self.dots(environment));
                let returned = self.many_times(|tracer| {
                    tracer.call_value(&value(1), &passed, environment, site)
                })?;
                unordered(returned)
            }
            "rapply" => {
                let held = self.everything_in(&value(0))?;
                let mut passed = vec![Argument::known(held.clone())];
                passed.extend(self.dots(environment));
                let returned = self.many_times(|tracer| {
                    tracer.call_value(&value(1), &passed, environment, site)
                })?;
                unordered(self.domain.join(&held, &returned))
            }
            "eval" => self.evaluate_value(&value(0), &value(1), &value(2), site)?,
            "do.call" => self.do_call(&value(0), &value(1), &value(2), environment, site)?,
            "stop" | ".dfltStop" => Value::impossible(),
            "warning" | ".dfltWarn" | "printDeferredWarnings" => {
                self.report(Finding::Effect("warning".into()));
                Value::plain()
            }
            "invokeRestart" => {
                self.exits_elsewhere += 1;
                Value::impossible()
            }
            ".addCondHands" | ".addRestart" | ".resetCondHands" | ".signalCondition"
            | "seterrmessage" | "mkUnbound" | "registerNamespace" | "importIntoEnv" => {
                Value::null()
            }
            "delayedAssign" => {
                let (Some(names), Some(evaluated_in), Some(assigned_in)) = (
                    value(0).only_strings(),
                    value(2).only_environments(),
                    value(3).only_environments(),
                ) else {
                    self.report(Finding::UnknownCode("delayedAssign()".into()));
                    return Ok(Value::null());
                };
                let Some(code) = code_held_by(&value(1)) else {
                    self.report(Finding::UnknownCode("delayedAssign()".into()));
                    return Ok(Value::null());
                };
                for assigned in &assigned_in {
                    for name in &names {
                        for evaluated in &evaluated_in {
                            let frame = self.frame_of(*evaluated);
                            self.environments.share(*assigned, name);
                            self.environments.bind_later(
                                *assigned,
                                name,
                                Arc::new(super::environment::Promise {
                                    code: code.clone(),
                                    environment: *evaluated,
                                    frame,
                                }),
                            );
                        }
                    }
                }
                Value::null()
            }
            "get" | "get0" | "exists" | "mget" => {
                let formals: &[&str] = match name {
                    "get0" => &["x", "envir", "mode", "inherits", "ifnotfound"],
                    "exists" => &["x", "envir", "mode", "inherits"],
                    _ => &["x", "envir", "mode", "inherits"],
                };
                if name == "mget" {
                    return Ok(Value::unknown());
                }
                let named = formals
                    .iter()
                    .zip(values)
                    .map(|(formal, value)| Argument::named(formal, value.clone()))
                    .collect::<Vec<_>>();
                self.model(name, &named, environment, site)?
            }
            "assign" => {
                self.assign_by_name("assign", &value(0), &value(1), &value(2))?;
                value(1)
            }
            "new.env" => self.new_environment(&value(1), site),
            "parent.env" => {
                let mut found = if value(0).only_environments().is_none() {
                    Value::unknown()
                } else {
                    Value::impossible()
                };
                for environment in value(0).environments() {
                    let parent = match *self.environments.place(environment) {
                        Place::Namespace(_)
                        | Place::Global
                        | Place::Outside
                        | Place::CallersOf(_) => None,
                        _ => self.environments.parent(environment),
                    };
                    let parent = parent.map_or_else(Value::unknown, Value::from);
                    found = self.domain.join(&found, &parent);
                }
                found
            }
            "parent.env<-" => {
                for environment in value(0).environments() {
                    self.environments
                        .open(environment, Openness::MayHoldAnything);
                }
                value(0)
            }
            "environment" => self.environment_of(&value(0), environment),
            "topenv" => self.top_environment(&value(0)),
            "parent.frame" | "sys.function" | "sys.call" | "sys.calls" | "sys.frame"
            | "sys.frames" | "sys.on.exit" | "match.call" => Value::unknown(),
            "sys.parent" | "sys.parents" | "sys.nframe" | "nargs" => Value::plain(),
            "env2list" => {
                let held = self.element(&value(0), None)?;
                unordered(held)
            }
            "formals" => self.formals_of(&value(0)),
            "body" => self.body_of(&value(0)),
            "unlist" | "as.vector" | "cbind" | "rbind" => {
                let positions = if matches!(name, "cbind" | "rbind") {
                    1..values.len()
                } else {
                    0..1
                };
                let mut result = Value::impossible();
                for position in positions {
                    if position > 1 && self.domain.is_unclassed(&values[position]) {
                        continue;
                    }
                    let called = self.dispatch(
                        &Generic {
                            name,
                            owner: Owner::Base,
                            fallback: Fallback::Primitive(name.into()),
                            position,
                            scope: None,
                        },
                        &values[position],
                        arguments,
                        environment,
                        site,
                    )?;
                    result = self.domain.join(&result, &called);
                }
                if name == "cbind" || name == "rbind" {
                    result = self.domain.join(&result, &Value::plain());
                }
                result
            }
            "copyDFattr" => self.with_attribute(&value(0), "row.names", &Value::plain()),
            "reg.finalizer" | "remove" | "lockEnvironment" | "lockBinding" | "unlockBinding" => {
                Value::null()
            }
            "as.function.default" | "makeLazy" | "lazyLoadDBfetch" | "getNamespaceValue" => {
                Value::unknown()
            }
            _ if ANSWERS_WITH_PLAIN_DATA.contains(&name) => Value::plain(),
            _ => self.unlisted_result(name, arguments, values)?,
        })
    }

    fn unlisted_result(
        &mut self,
        name: &str,
        arguments: &[Argument],
        values: &[Value],
    ) -> Traced<Value> {
        let holds_functions = values
            .iter()
            .any(|value| value.may_be_anything() || value.parts().iter().any(Part::is_function));
        if holds_functions {
            self.report(Finding::UnknownFunction(
                format!(".Internal({name}())").into(),
            ));
            if self.cover != Cover::Hook {
                for argument in arguments {
                    let value = self.argument_value(argument)?;
                    self.expose(&value)?;
                }
            }
            return Ok(self.unfollowed());
        }
        if !ANSWERS_WITH_BASE_DATA.contains(&name) && !KEEPS_ATTRIBUTES.contains(&name) {
            self.report_unlisted(name);
        }
        Ok(self.made_by_base(values))
    }

    pub(super) fn model(
        &mut self,
        name: &str,
        arguments: &[Argument],
        environment: EnvironmentId,
        site: &Site,
    ) -> Traced<Value> {
        Ok(self
            .modelled("base", name, arguments, environment, site)?
            .unwrap_or_else(Value::unknown))
    }

    fn formals_of(&mut self, function: &Value) -> Value {
        let of_unknown = if function.may_be_anything() {
            let list = Object::list(Contents::Mixed {
                fields: BTreeMap::new(),
                rest: Value::unknown(),
            });
            self.domain.join(&list.into(), &Value::null())
        } else {
            Value::impossible()
        };
        let of_known = self.of_each_closure(function, |closure| {
            if closure.code.parameters.is_empty() {
                return Value::null();
            }
            Object::list(Contents::Ordered(
                closure
                    .code
                    .parameters
                    .iter()
                    .map(|parameter| {
                        let default = parameter
                            .default
                            .as_ref()
                            .map_or_else(|| Part::AnyCode.into(), quoted);
                        (Some(parameter.name.clone()), default)
                    })
                    .collect(),
            ))
            .into()
        });
        self.domain.join(&of_unknown, &of_known)
    }

    fn body_of(&mut self, function: &Value) -> Value {
        if function.may_be_anything() {
            return Value::unknown();
        }
        self.of_each_closure(function, |closure| quoted(&closure.code.body))
    }

    fn of_each_closure(&mut self, function: &Value, read: impl Fn(&Closure) -> Value) -> Value {
        let mut found = Value::impossible();
        for part in function.parts() {
            let value = match part {
                Part::Function(closure) => read(closure),
                Part::Installed(owner, name) => match self.installed_function(*owner, name) {
                    Ok(Some(closure)) => read(&closure),
                    _ => Value::null(),
                },
                _ => Value::null(),
            };
            found = self.domain.join(&found, &value);
        }
        found
    }

    pub(super) fn everything_in(&mut self, value: &Value) -> Traced<Value> {
        let mut all = Value::impossible();
        let mut layer = value.clone();
        for _ in 0..8 {
            layer = self.element(&layer, None)?;
            let joined = self.domain.join(&all, &layer);
            if joined.is_same_as(&all) {
                return Ok(all);
            }
            all = joined;
        }
        Ok(Value::unknown())
    }

    pub(super) fn element(&mut self, value: &Value, key: Option<&Value>) -> Traced<Value> {
        self.element_matching(value, key, false)
    }

    fn element_matching(
        &mut self,
        value: &Value,
        key: Option<&Value>,
        partial: bool,
    ) -> Traced<Value> {
        if key.is_some_and(Value::is_unfollowed) {
            self.leave_unreported(Finding::UnknownFunction("[[".into()));
            return Ok(Value::unfollowed());
        }
        let keys = key.and_then(Value::only_constants).map(|keys| {
            keys.into_iter()
                .map(|key| KnownValue::clone(key))
                .collect::<Vec<_>>()
        });
        let mut found = if value.may_be_anything() {
            Value::unknown()
        } else {
            Value::impossible()
        };
        for part in value.parts() {
            let held = match part {
                Part::Constant(constant) if constant.data == ValueData::Null => {
                    if key.is_some() {
                        Value::null()
                    } else {
                        continue;
                    }
                }
                Part::Constant(constant) => {
                    let elements = self.elements_of_constant(constant);
                    let is_list = matches!(constant.data, ValueData::List(_));
                    self.pick(&elements, keys.as_deref(), partial, is_list)
                }
                Part::Object(object) => match &object.contents {
                    Contents::Ordered(elements) => {
                        self.pick(elements, keys.as_deref(), partial, true)
                    }
                    Contents::Mixed { fields, rest } => {
                        let names = keys.as_ref().and_then(|keys| {
                            keys.iter()
                                .map(|key| key.single_string().cloned())
                                .collect::<Option<Vec<_>>>()
                        });
                        match names.filter(|_| !partial) {
                            Some(names) => {
                                let mut held = Value::impossible();
                                for name in names {
                                    let value = match fields.get(&name) {
                                        Some(value) => value.clone(),
                                        None => self.domain.join(rest, &Value::null()),
                                    };
                                    held = self.domain.join(&held, &value);
                                }
                                held
                            }
                            None => {
                                let held = self
                                    .domain
                                    .join_all(fields.values().cloned().chain([rest.clone()]));
                                if key.is_some() {
                                    self.domain.join(&held, &Value::null())
                                } else {
                                    held
                                }
                            }
                        }
                    }
                    Contents::Unlisted(held) => {
                        let holds_more = held
                            .parts()
                            .iter()
                            .any(|part| matches!(part, Part::Object(_) | Part::Constant(_)));
                        let mut inner = self.domain.join(held, &Value::plain());
                        if holds_more {
                            let deeper = self.element(held, None)?;
                            inner = self.domain.join(&inner, &deeper);
                        }
                        inner
                    }
                },
                Part::Environment(environment) => {
                    let names = keys.as_ref().and_then(|keys| {
                        keys.iter()
                            .map(|key| key.single_string().cloned())
                            .collect::<Option<Vec<_>>>()
                    });
                    match names {
                        Some(names) => {
                            let mut held = Value::impossible();
                            for name in names {
                                let own = self.own_value(*environment, &name)?;
                                let certain = self.is_certain(*environment, &name);
                                let value = match own {
                                    Some(value) if certain => value,
                                    Some(value) => self.domain.join(&value, &Value::null()),
                                    None => Value::null(),
                                };
                                held = self.domain.join(&held, &value);
                            }
                            held
                        }
                        None => self.all_bindings(*environment)?,
                    }
                }
                Part::Plain => Value::plain(),
                Part::Unfollowed => Value::unfollowed(),
                Part::RoutineAddress(_) => continue,
                Part::Inert(_) => part.clone().into(),
                Part::Code(Code::Call(call)) => match keys.as_deref().and_then(sole_index) {
                    Some(1) => quoted(&call.function),
                    Some(position) => match call.arguments.get(position - 2) {
                        Some(argument) => argument
                            .value
                            .as_ref()
                            .map_or_else(|| Part::AnyCode.into(), quoted),
                        None => Value::impossible(),
                    },
                    None => {
                        let parts = std::iter::once(quoted(&call.function)).chain(
                            call.arguments
                                .iter()
                                .filter_map(|argument| argument.value.as_ref())
                                .map(quoted),
                        );
                        self.domain.join_all(parts)
                    }
                },
                Part::Code(_) | Part::AnyCode => {
                    self.domain.join(&Part::AnyCode.into(), &Value::plain())
                }
                Part::Function(_) | Part::Installed(..) => Value::impossible(),
            };
            found = self.domain.join(&found, &held);
        }
        Ok(found)
    }

    pub(super) fn names_bound_in(&self, environment: EnvironmentId) -> Option<BTreeSet<Atom>> {
        let held = self.environments.get_with_bindings(environment);
        let mut names = held.bindings.keys().cloned().collect::<BTreeSet<_>>();
        match &held.place {
            Place::Namespace(_) | Place::Base | Place::Outside | Place::CallersOf(_) => {
                return None;
            }
            Place::Private(package, label) => {
                let stored = self.private_environments.get(&(*package, label.clone()))?;
                names.extend(stored.bindings.keys().map(|name| Atom::from(name.as_str())));
            }
            Place::Global | Place::Empty | Place::Frame(_) | Place::Created(..) => {}
        }
        (held.openness == Openness::Closed).then_some(names)
    }

    fn all_bindings(&mut self, environment: EnvironmentId) -> Traced<Value> {
        let Some(names) = self.names_bound_in(environment) else {
            return Ok(Value::unknown());
        };
        let mut found = self
            .environments
            .get(environment)
            .under_unknown_names
            .clone();
        for name in names {
            if let Some(value) = self.own_value(environment, &name)? {
                found = self.domain.join(&found, &value);
            }
        }
        Ok(found)
    }

    fn pick(
        &self,
        elements: &[(Option<Atom>, Value)],
        keys: Option<&[KnownValue]>,
        partial: bool,
        is_list: bool,
    ) -> Value {
        let absent = || {
            if is_list {
                Value::null()
            } else {
                Value::impossible()
            }
        };
        let everything = || {
            self.domain
                .join_all(elements.iter().map(|(_, value)| value.clone()))
        };
        let Some(keys) = keys else {
            return everything();
        };
        let mut found = Value::impossible();
        for key in keys {
            let value = if let Some(name) = key.single_string() {
                let exact = elements
                    .iter()
                    .find(|(known, _)| known.as_ref() == Some(name));
                let mut starting = elements.iter().filter(|(known, _)| {
                    partial
                        && known
                            .as_ref()
                            .is_some_and(|known| known.starts_with(name.as_str()))
                });
                match (exact, starting.next(), starting.next()) {
                    (Some((_, value)), ..) | (None, Some((_, value)), None) => value.clone(),
                    _ => absent(),
                }
            } else if let Some(position) = sole_index(std::slice::from_ref(key)) {
                elements
                    .get(position - 1)
                    .map_or_else(Value::impossible, |(_, value)| value.clone())
            } else {
                self.domain.join(&everything(), &absent())
            };
            found = self.domain.join(&found, &value);
        }
        found
    }

    pub(super) fn primitive_default(
        &mut self,
        name: &str,
        arguments: &[Argument],
        caller: EnvironmentId,
        site: &Site,
    ) -> Traced<Value> {
        let values = self.argument_values(arguments)?;
        let value = self.primitive_given(name, arguments, &values, caller, site)?;
        Ok(self.unless_already_reported(value, &values, name))
    }

    fn primitive_given(
        &mut self,
        name: &str,
        arguments: &[Argument],
        values: &[Value],
        caller: EnvironmentId,
        site: &Site,
    ) -> Traced<Value> {
        if values.iter().any(Value::is_impossible) {
            return Ok(Value::impossible());
        }
        match name {
            "emptyenv" => return Ok(self.environments.at(Place::Empty, None).into()),
            "baseenv" => return Ok(self.base().into()),
            "globalenv" => return Ok(self.global().into()),
            "interactive" => return Ok(Value::either()),
            "nargs" => return Ok(self.count_of_arguments(caller)),
            _ => {}
        }
        let Some(first) = values.first().cloned() else {
            return Ok(match name {
                "invisible" | "c" => Value::null(),
                _ => Value::plain(),
            });
        };
        let has_spread = arguments.iter().any(|argument| {
            matches!(
                argument.content,
                super::environment::Content::AnyNumberOf(_)
            )
        });
        let second = values.get(1).cloned();
        let last = values.last().cloned().unwrap_or_default();
        if arguments.len() == 1
            && !has_spread
            && let Some(answer) = self.answer(name, &first)
        {
            return Ok(answer);
        }
        Ok(match name {
            "invisible" | "Recall" => first,
            "as.environment" | "environment<-" if has_spread => Value::unknown(),
            "as.environment" => self.model(name, arguments, caller, site)?,
            "environment<-" => self.in_environment(&first, &last),
            "standardGeneric" => self.unknown_call(arguments, site)?,
            "lazyLoadDBfetch" => Value::unknown(),
            "[[" | ".subset2" => {
                let key = if arguments.len() == 2 && !has_spread {
                    second
                } else {
                    None
                };
                let any = key.is_none();
                let found = self.element(&first, key.as_ref())?;
                if any {
                    self.domain.join(&found, &Value::null())
                } else {
                    found
                }
            }
            "$" => self.element_matching(&first, second.as_ref(), true)?,
            "@" => match self.domain.is_inert(&first) {
                true => self.made_by_base(values),
                false => Value::unknown(),
            },
            "@<-" => Value::unknown(),
            "[" | ".subset" => {
                let key = if arguments.len() == 2 && !has_spread {
                    second
                } else {
                    None
                };
                self.subset(&first, key.as_ref())
            }
            "[[<-" | "$<-" => {
                let key = if values.len() == 3 { second } else { None };
                self.replace_element(&first, key.as_ref(), &last)?
            }
            "[<-" => self.replace_subset(&first, &last)?,
            "class<-" | "oldClass<-" | ".class<-" => self.with_attribute(&first, "class", &last),
            "names<-" => self.with_attribute(&first, "names", &last),
            "dim<-" | "dimnames<-" | "levels<-" | "length<-" => {
                self.with_attribute(&first, name.trim_end_matches("<-"), &last)
            }
            "attr<-" => match second.and_then(|names| names.only_strings()) {
                Some(names) if values.len() == 3 => {
                    let mut result = Value::impossible();
                    for name in names {
                        let changed = self.with_attribute(&first, &name, &last);
                        result = self.domain.join(&result, &changed);
                    }
                    result
                }
                _ => Value::unknown(),
            },
            "attributes<-" => self.with_attributes(&first, &last),
            "unclass" => self.with_classes(&first, &[]),
            "attr" => {
                let names = second.and_then(|names| names.only_strings());
                match names {
                    Some(names) => {
                        let mut result = Value::impossible();
                        for name in names {
                            let held = self.attribute_of(&first, &name);
                            result = self.domain.join(&result, &held);
                        }
                        result
                    }
                    None => self.any_attribute(&first),
                }
            }
            "attributes" => {
                let held = self.any_attribute(&first);
                let classes = self.class_of(&first, false);
                Object::list(Contents::Mixed {
                    fields: [("class".into(), classes)].into_iter().collect(),
                    rest: held,
                })
                .into()
            }
            "levels" | "dim" | "dimnames" => self.attribute_of(&first, name),
            "c" => self.combined(arguments)?,
            "unlist" => {
                let held = self.everything_in(&first)?;
                match self.domain.inert_classes(&held) {
                    Some(classes) if classes.is_empty() => {
                        self.domain.join(&Value::plain(), &self.made_by_base(&[]))
                    }
                    _ => self.domain.join(&first, &unordered(held)),
                }
            }
            "as.vector" => self.as_vector(&first, second.as_ref())?,
            "as.call" => self.as_call(&first, site),
            "call" => {
                let mut elements = vec![(None, first)];
                for argument in &arguments[1..] {
                    let value = self.argument_value(argument)?;
                    elements.push((argument.name.clone(), value));
                }
                if let Some(name) = elements[0]
                    .1
                    .sole_constant()
                    .and_then(|name| name.single_string().cloned())
                {
                    elements[0].1 = quoted(&Code::Name(name));
                }
                if has_spread {
                    Part::AnyCode.into()
                } else {
                    self.as_call(&Object::list(Contents::Ordered(elements)).into(), site)
                }
            }
            "rep" | "rep_len" | "rep.int" => match self.domain.inert_classes(&first) {
                Some(_) if self.domain.is_unclassed(&first) => Value::plain(),
                Some(_) => first,
                None => {
                    let held = self.element(&first, None)?;
                    unordered(held)
                }
            },
            "xtfrm" | "seq.int" | "enc2utf8" | "enc2native" | "as.character" | "as.integer"
            | "as.double" | "as.numeric" | "as.logical" | "as.complex" | "as.raw" => Value::plain(),
            _ if ANSWERS_WITH_PLAIN_DATA.contains(&name) => Value::plain(),
            _ => {
                if super::dispatch::group_of(name).is_none()
                    && !KEEPS_ATTRIBUTES.contains(&name)
                    && !ANSWERS_WITH_BASE_DATA.contains(&name)
                {
                    self.report_unlisted(name);
                }
                self.keeping_attributes(values)
            }
        })
    }

    fn keeping_attributes(&mut self, values: &[Value]) -> Value {
        let mut result = Value::plain();
        for value in values {
            if value.may_be_anything() {
                return Value::unknown();
            }
            for part in value.parts() {
                let kept = match part {
                    Part::Inert(_) => part.clone().into(),
                    Part::Constant(_) | Part::Object(_) => {
                        let mut object = self.opened(part);
                        if object.classes.is_empty() && object.attributes.is_impossible() {
                            continue;
                        }
                        object.contents = Contents::Unlisted(Value::plain());
                        object.into()
                    }
                    _ => continue,
                };
                result = self.domain.join(&result, &kept);
            }
        }
        result
    }

    fn count_of_arguments(&self, caller: EnvironmentId) -> Value {
        let Some(frame) = self.frame_of(caller) else {
            return Value::plain();
        };
        let arguments = self.passed_to(frame);
        let is_open = arguments.iter().any(|argument| {
            matches!(
                argument.content,
                super::environment::Content::AnyNumberOf(_)
            )
        });
        match i32::try_from(arguments.len()) {
            Ok(count) if !is_open => integer(count),
            _ => Value::plain(),
        }
    }

    fn answer(&self, question: &str, value: &Value) -> Option<Value> {
        if value.may_be_anything() {
            return match question {
                "is.null" | "is.function" | "is.environment" | "is.list" | "is.character"
                | "is.logical" | "is.object" | "is.primitive" | "is.symbol" | "is.call" => {
                    Some(Value::either())
                }
                "class" => Some(Value::plain()),
                _ => None,
            };
        }
        match question {
            "class" => return Some(self.class_of(value, true)),
            "oldClass" => return Some(self.class_of(value, false)),
            "length" => {
                let mut lengths = Value::impossible();
                for part in value.parts() {
                    let Part::Object(object) = part else {
                        return None;
                    };
                    let Contents::Ordered(elements) = &object.contents else {
                        return None;
                    };
                    let length = integer(i32::try_from(elements.len()).ok()?);
                    lengths = self.domain.join(&lengths, &length);
                }
                return Some(lengths);
            }
            "names" => {
                let mut names = Value::impossible();
                for part in value.parts() {
                    let known = match part {
                        Part::Object(object) => match &object.contents {
                            Contents::Ordered(elements)
                                if elements.iter().all(|(name, _)| name.is_none()) =>
                            {
                                Value::null()
                            }
                            Contents::Ordered(elements) => Value::strings(
                                elements
                                    .iter()
                                    .map(|(name, _)| name.clone().unwrap_or_else(|| "".into())),
                            ),
                            _ => Value::plain(),
                        },
                        Part::Function(_) | Part::Installed(..) => Value::null(),
                        _ => Value::plain(),
                    };
                    names = self.domain.join(&names, &known);
                }
                return Some(names);
            }
            _ => {}
        }
        let mut truth = Truth::default();
        for part in value.parts() {
            match self.answer_for(question, part)? {
                Some(answer) => {
                    truth.may_hold |= answer;
                    truth.may_fail |= !answer;
                }
                None => return Some(Value::either()),
            }
        }
        Some(truth.into())
    }

    fn answer_for(&self, question: &str, part: &Part) -> Option<Option<bool>> {
        let data = match part {
            Part::Constant(value) => Some(&value.data),
            _ => None,
        };
        let is_loose = match part {
            Part::Plain | Part::Inert(_) | Part::Unfollowed => true,
            Part::Object(object) => matches!(object.contents, Contents::Unlisted(_)),
            _ => false,
        };
        let is = |holds: bool| if is_loose { None } else { Some(holds) };
        Some(match question {
            "is.null" => match part {
                Part::Object(object)
                    if !object.classes.is_empty() || !object.attributes.is_impossible() =>
                {
                    Some(false)
                }
                _ => is(data == Some(&ValueData::Null)),
            },
            "is.function" => match part {
                Part::Plain => Some(false),
                _ => is(part.is_function()),
            },
            "is.primitive" => match part {
                Part::Installed(Owner::Base, name) => Some(self.is_primitive(name)),
                Part::Plain => Some(false),
                _ => is(false),
            },
            "is.environment" => match part {
                Part::Plain => Some(false),
                _ => is(matches!(part, Part::Environment(_))),
            },
            "is.list" => is(part.is_list() == Some(true)),
            "is.character" => is(matches!(data, Some(ValueData::Character(_)))),
            "is.logical" => is(matches!(data, Some(ValueData::Logical(_)))),
            "is.symbol" | "is.name" => match part {
                Part::Plain => Some(false),
                Part::AnyCode => None,
                _ => is(matches!(part, Part::Code(Code::Name(_)))),
            },
            "is.call" => match part {
                Part::Plain => Some(false),
                Part::AnyCode => None,
                _ => is(matches!(part, Part::Code(Code::Call(_)))),
            },
            "is.object" => match part {
                Part::Plain | Part::Code(_) | Part::AnyCode => Some(false),
                Part::Inert(_)
                | Part::RoutineAddress(_)
                | Part::Environment(_)
                | Part::Unfollowed => None,
                Part::Constant(value) => Some(value.attribute("class").is_some()),
                Part::Object(object) => Some(!object.classes.is_empty()),
                Part::Function(closure) => Some(!closure.classes.is_empty()),
                Part::Installed(..) => Some(false),
            },
            _ => return None,
        })
    }

    fn is_primitive(&self, name: &str) -> bool {
        matches!(
            self.objects.get(&(Owner::Base, name.into())),
            Some(Some(object)) if matches!(
                object.value.known().map(|value| &value.data),
                Some(ValueData::Primitive(_))
            )
        )
    }

    fn class_of(&self, value: &Value, with_implicit: bool) -> Value {
        use super::dispatch::Classes;
        if value.may_be_anything() {
            return Value::plain();
        }
        let mut found = Value::impossible();
        for part in value.parts() {
            let is_object = |part: &Part| match part {
                Part::Constant(value) => value.attribute("class").is_some(),
                Part::Object(object) => !object.classes.is_empty(),
                Part::Function(closure) => !closure.classes.is_empty(),
                _ => false,
            };
            for classes in self.dispatch_classes(part, with_implicit) {
                let known = match classes {
                    Classes::Exactly(classes) if classes.is_empty() => {
                        if with_implicit {
                            Value::plain()
                        } else {
                            Value::null()
                        }
                    }
                    Classes::Exactly(classes) => {
                        let is_single = is_object(part)
                            || matches!(
                                part,
                                Part::Function(_)
                                    | Part::Installed(..)
                                    | Part::Environment(_)
                                    | Part::Code(_)
                            )
                            || classes.len() == 1;
                        if is_single {
                            Value::strings(classes.iter().map(|class| class.as_str().into()))
                        } else {
                            Value::plain()
                        }
                    }
                    Classes::Among(_) | Classes::Any => Value::plain(),
                };
                found = self.domain.join(&found, &known);
            }
        }
        found
    }

    fn any_attribute(&self, value: &Value) -> Value {
        if value.may_be_anything() {
            return Value::unknown();
        }
        let mut found = Value::plain();
        for part in value.parts() {
            let held = match part {
                Part::Constant(value) => self.domain.join_all(
                    value
                        .attributes
                        .iter()
                        .map(|(_, attribute)| evaluated(attribute)),
                ),
                Part::Object(object) => object.attributes.clone(),
                Part::Function(closure) => closure.attributes.clone(),
                Part::Environment(environment) => {
                    self.environments.get(*environment).attributes.clone()
                }
                Part::Unfollowed => Value::unfollowed(),
                Part::RoutineAddress(_) => Value::unknown(),
                Part::Inert(_) => part.clone().into(),
                Part::Plain | Part::Code(_) | Part::AnyCode | Part::Installed(..) => Value::null(),
            };
            found = self.domain.join(&found, &held);
        }
        found
    }

    fn attribute_of(&self, value: &Value, name: &str) -> Value {
        match name {
            "class" => return self.class_of(value, false),
            "names" => {
                return self
                    .answer("names", value)
                    .unwrap_or_else(|| self.any_attribute(value));
            }
            _ => {}
        }
        if value.may_be_anything() {
            return Value::unknown();
        }
        let mut found = Value::impossible();
        for part in value.parts() {
            let held = match part {
                Part::Constant(value) => match value.attribute(name) {
                    Some(attribute) => evaluated(attribute),
                    None if value
                        .attributes
                        .iter()
                        .any(|(known, _)| known.starts_with(name)) =>
                    {
                        self.any_attribute(&part.clone().into())
                    }
                    None => Value::null(),
                },
                Part::Plain => self.domain.join(&Value::plain(), &Value::null()),
                _ => {
                    let held = self.any_attribute(&part.clone().into());
                    let holds_none = match part {
                        Part::Object(object) => object.attributes.is_impossible(),
                        Part::Function(closure) => closure.attributes.is_impossible(),
                        Part::Environment(environment) => self
                            .environments
                            .get(*environment)
                            .attributes
                            .is_impossible(),
                        Part::Installed(..) | Part::Code(_) => true,
                        _ => false,
                    };
                    if holds_none {
                        Value::null()
                    } else {
                        self.domain.join(&held, &Value::null())
                    }
                }
            };
            found = self.domain.join(&found, &held);
        }
        found
    }

    fn with_attributes(&mut self, value: &Value, given: &Value) -> Value {
        if given
            .sole_constant()
            .is_some_and(|given| given.data == ValueData::Null)
        {
            return self.with_classes(value, &[]);
        }
        let elements = match given.parts() {
            [Part::Object(object)] if !given.may_be_anything() => match &object.contents {
                Contents::Ordered(elements) => Some(elements.clone()),
                _ => None,
            },
            [Part::Constant(constant)] if !given.may_be_anything() => {
                Some(self.elements_of_constant(constant))
            }
            _ => None,
        };
        let Some(elements) = elements else {
            return if self.domain.is_inert(value) && self.domain.is_inert(given) {
                Part::Inert(self.every_class.clone()).into()
            } else {
                Value::unknown()
            };
        };
        let mut result = self.with_classes(value, &[]);
        for (name, attribute) in elements {
            let Some(name) = name else { continue };
            result = self.with_attribute(&result, &name, &attribute);
        }
        result
    }

    fn in_environment(&mut self, function: &Value, environment: &Value) -> Value {
        let Some(environments) = environment.only_environments() else {
            return Value::unknown();
        };
        if function.may_be_anything() {
            return Value::unknown();
        }
        let mut result = Value::impossible();
        for part in function.parts() {
            let closure = match part {
                Part::Function(closure) => Some(Arc::clone(closure)),
                Part::Installed(owner, name) => {
                    self.installed_function(*owner, name).ok().flatten()
                }
                _ => None,
            };
            for environment in &environments {
                let changed = match &closure {
                    Some(closure) => Part::Function(Arc::new(Closure {
                        environment: *environment,
                        ..Closure::clone(closure)
                    }))
                    .into(),
                    None => self.with_attribute(
                        &part.clone().into(),
                        ".Environment",
                        &(*environment).into(),
                    ),
                };
                result = self.domain.join(&result, &changed);
            }
        }
        result
    }

    fn subset(&mut self, value: &Value, key: Option<&Value>) -> Value {
        let mut result = if value.may_be_anything() {
            Value::unknown()
        } else {
            Value::impossible()
        };
        let constant = key.and_then(Value::sole_constant).cloned();
        for part in value.parts() {
            let kept = match part {
                Part::Constant(_) | Part::Object(_) => {
                    let object = self.opened(part);
                    let contents = match (&object.contents, &constant) {
                        (Contents::Ordered(elements), Some(key)) => chosen(elements, key),
                        _ => None,
                    };
                    let contents = match (contents, &object.contents) {
                        (Some(contents), _) => contents,
                        (None, Contents::Unlisted(held)) => Contents::Unlisted(held.clone()),
                        (None, contents) => Contents::Mixed {
                            fields: Default::default(),
                            rest: self.domain.join(
                                &self.domain.join_all(contents.values().into_iter().cloned()),
                                &Value::null(),
                            ),
                        },
                    };
                    let is_factor = object.classes.iter().any(|class| class == "factor");
                    let subset: Value = if matches!(&contents, Contents::Unlisted(held) if *held == Value::plain())
                    {
                        Value::plain()
                    } else {
                        Object::list(contents.clone()).into()
                    };
                    if is_factor {
                        self.domain
                            .join(&subset, &Object { contents, ..object }.into())
                    } else {
                        subset
                    }
                }
                Part::RoutineAddress(_) => continue,
                Part::Plain | Part::Inert(_) | Part::Unfollowed => part.clone().into(),
                Part::Code(_) | Part::AnyCode => Part::AnyCode.into(),
                Part::Function(_) | Part::Installed(..) | Part::Environment(_) => continue,
            };
            result = self.domain.join(&result, &kept);
        }
        result
    }

    pub(super) fn assign_with(
        &mut self,
        operation: &str,
        environment: EnvironmentId,
        name: &Atom,
        value: &Value,
    ) -> Traced<()> {
        self.run_active_binding(environment, name, &[Argument::known(value.clone())])?;
        if matches!(
            *self.environments.place(environment),
            Place::Global | Place::Base
        ) {
            self.report(Finding::Effect(operation.into()));
        }
        if self.environments.place(environment).is_unknown() {
            self.report(Finding::UnknownCode(
                format!("{operation} into an unknown environment").into(),
            ));
            return Ok(());
        }
        self.environments
            .assign_sometime(&self.domain, environment, name, value);
        Ok(())
    }

    fn replace_element(
        &mut self,
        object: &Value,
        key: Option<&Value>,
        value: &Value,
    ) -> Traced<Value> {
        let mut result = if object.may_be_anything() {
            self.report(Finding::UnknownCode(
                "an assignment into an unknown object".into(),
            ));
            Value::unknown()
        } else {
            Value::impossible()
        };
        let names = key.and_then(Value::only_strings);
        let removes = value
            .sole_constant()
            .is_some_and(|value| value.data == ValueData::Null);
        let stores_data = !value.may_be_anything()
            && self.domain.is_unclassed(value)
            && self
                .domain
                .inert_classes(value)
                .is_some_and(|classes| classes.is_empty());
        for part in object.parts() {
            let changed: Value = match part {
                Part::Environment(environment) => {
                    match &names {
                        Some(names) => {
                            for name in names {
                                self.assign_with("<-", *environment, name, value)?;
                            }
                        }
                        None => {
                            self.assign_by_name(
                                "<-",
                                &key.cloned().unwrap_or_else(Value::unknown),
                                value,
                                &part.clone().into(),
                            )?;
                        }
                    }
                    part.clone().into()
                }
                Part::Function(_) | Part::Installed(..) => continue,
                Part::Code(_) | Part::AnyCode => Part::AnyCode.into(),
                Part::Unfollowed => Value::unfollowed(),
                Part::RoutineAddress(_) => continue,
                Part::Inert(_) => match self.domain.inert_classes(value) {
                    Some(classes) => self.domain.join(
                        &part.clone().into(),
                        &Part::Inert(self.domain.set_of(classes)).into(),
                    ),
                    None => Value::unknown(),
                },
                Part::Plain if stores_data => Value::plain(),
                Part::Constant(constant)
                    if stores_data
                        && !matches!(constant.data, ValueData::List(_) | ValueData::Null) =>
                {
                    let mut object = self.opened(part);
                    if object.classes.is_empty() && object.attributes.is_impossible() {
                        Value::plain()
                    } else {
                        object.contents = Contents::Unlisted(Value::plain());
                        object.into()
                    }
                }
                Part::Constant(_) | Part::Plain | Part::Object(_) => {
                    let mut object = match part {
                        Part::Constant(constant) if constant.data == ValueData::Null => {
                            Object::list(Contents::Ordered(Vec::new()))
                        }
                        _ => self.opened(part),
                    };
                    object.contents =
                        self.stored_in(object.contents, names.as_deref(), key, value, removes);
                    self.domain.settled(object)
                }
            };
            result = self.domain.join(&result, &changed);
        }
        Ok(result)
    }

    fn stored_in(
        &self,
        contents: Contents,
        names: Option<&[Atom]>,
        key: Option<&Value>,
        value: &Value,
        removes: bool,
    ) -> Contents {
        let index = key
            .and_then(Value::sole_constant)
            .and_then(|key| sole_index(&[KnownValue::clone(key)]));
        match (contents, names) {
            (Contents::Ordered(mut elements), Some([name])) => {
                let position = elements
                    .iter()
                    .position(|(known, _)| known.as_ref() == Some(name));
                match position {
                    Some(position) if removes => {
                        elements.remove(position);
                    }
                    Some(position) => elements[position].1 = value.clone(),
                    None if removes => {}
                    None => elements.push((Some(name.clone()), value.clone())),
                }
                Contents::Ordered(elements)
            }
            (Contents::Ordered(mut elements), None)
                if index.is_some_and(|index| index <= elements.len() + 1) && !removes =>
            {
                let index = index.unwrap_or(1);
                if index <= elements.len() {
                    elements[index - 1].1 = value.clone();
                } else {
                    elements.push((None, value.clone()));
                }
                Contents::Ordered(elements)
            }
            (Contents::Unlisted(held), _) => Contents::Unlisted(self.domain.join(&held, value)),
            (contents, names) => {
                let (mut fields, mut rest) = self.domain.fields(&contents);
                match names {
                    Some(names) => {
                        for name in names {
                            let known = fields
                                .remove(name)
                                .unwrap_or_else(|| self.domain.join(&rest, &Value::null()));
                            let stored = if names.len() == 1 {
                                value.clone()
                            } else {
                                self.domain.join(&known, value)
                            };
                            fields.insert(name.clone(), stored);
                        }
                    }
                    None => {
                        rest = self.domain.join(&rest, value);
                        for held in fields.values_mut() {
                            *held = self.domain.join(held, value);
                        }
                    }
                }
                Contents::Mixed { fields, rest }
            }
        }
    }

    fn replace_subset(&mut self, object: &Value, value: &Value) -> Traced<Value> {
        if object.may_be_anything() || value.may_be_anything() {
            return Ok(Value::unknown());
        }
        let stores_data = self.domain.is_unclassed(value)
            && self.domain.is_inert(value)
            && value
                .parts()
                .iter()
                .all(|part| part.is_list() != Some(true));
        let held = self.element(value, None)?;
        let mut result = Value::impossible();
        for part in object.parts() {
            let changed = match part {
                Part::Plain if stores_data => Value::plain(),
                Part::Constant(_) | Part::Plain | Part::Object(_) => {
                    let mut object = self.opened(part);
                    let all = self
                        .domain
                        .join_all(object.contents.values().into_iter().cloned());
                    let all = self.domain.join(&all, &held);
                    object.contents = match object.contents {
                        Contents::Unlisted(_) if stores_data => Contents::Unlisted(all),
                        _ => Contents::Mixed {
                            fields: Default::default(),
                            rest: self.domain.join(&all, &Value::null()),
                        },
                    };
                    object.into()
                }
                Part::Unfollowed => Value::unfollowed(),
                Part::RoutineAddress(_) => continue,
                Part::Inert(_) => match self.domain.inert_classes(value) {
                    Some(classes) => self.domain.join(
                        &part.clone().into(),
                        &Part::Inert(self.domain.set_of(classes)).into(),
                    ),
                    None => Value::unknown(),
                },
                Part::Code(_) | Part::AnyCode => Part::AnyCode.into(),
                Part::Function(_) | Part::Installed(..) | Part::Environment(_) => continue,
            };
            result = self.domain.join(&result, &changed);
        }
        Ok(result)
    }

    fn combined(&mut self, arguments: &[Argument]) -> Traced<Value> {
        let mut elements = Vec::new();
        let mut is_ordered = true;
        let mut holds_a_list = false;
        for argument in arguments {
            let value = self.argument_value(argument)?;
            if value.may_be_anything() {
                return Ok(Value::unknown());
            }
            let is_single = value.parts().len() == 1
                && !matches!(
                    argument.content,
                    super::environment::Content::AnyNumberOf(_)
                );
            let prefix = argument.name.clone().filter(|name| !name.is_empty());
            for part in value.parts() {
                let inner = match part {
                    Part::Constant(constant) => {
                        holds_a_list |= matches!(constant.data, ValueData::List(_));
                        Some(self.elements_of_constant(constant))
                    }
                    Part::Object(object) => match &object.contents {
                        Contents::Ordered(elements) => {
                            holds_a_list = true;
                            Some(elements.clone())
                        }
                        contents => {
                            holds_a_list |= matches!(contents, Contents::Mixed { .. })
                                || !self.domain.is_inert(&part.clone().into());
                            None
                        }
                    },
                    Part::Function(_)
                    | Part::Installed(..)
                    | Part::Environment(_)
                    | Part::Code(_)
                    | Part::AnyCode => {
                        holds_a_list = true;
                        Some(vec![(None, part.clone().into())])
                    }
                    Part::Plain | Part::Inert(_) | Part::RoutineAddress(_) | Part::Unfollowed => {
                        None
                    }
                };
                match inner {
                    Some(inner) if is_single && prefix.is_none() => elements.extend(inner),
                    Some(inner) if is_single && inner.len() == 1 && inner[0].0.is_none() => {
                        elements.push((prefix.clone(), inner[0].1.clone()));
                    }
                    Some(inner) => {
                        is_ordered = false;
                        elements.extend(inner.into_iter().map(|(_, value)| (None, value)));
                    }
                    None => {
                        is_ordered = false;
                        let held = self.element(&part.clone().into(), None)?;
                        elements.push((None, held));
                    }
                }
            }
        }
        if !holds_a_list {
            let values = elements
                .into_iter()
                .map(|(_, value)| value)
                .collect::<Vec<_>>();
            return Ok(
                if values.iter().all(|value| self.domain.is_unclassed(value)) {
                    Value::plain()
                } else {
                    self.made_by_base(&values)
                },
            );
        }
        let contents = if is_ordered {
            Contents::Ordered(elements)
        } else {
            Contents::Mixed {
                fields: Default::default(),
                rest: self
                    .domain
                    .join_all(elements.into_iter().map(|(_, value)| value)),
            }
        };
        Ok(self.domain.settled(Object::list(contents)))
    }

    fn as_vector(&mut self, value: &Value, mode: Option<&Value>) -> Traced<Value> {
        let mode = mode
            .and_then(Value::sole_constant)
            .and_then(|mode| mode.single_string().cloned());
        let Some(mode) = mode else {
            return Ok(Value::unknown());
        };
        Ok(match mode.as_str() {
            "symbol" | "name" => {
                let names = names_in(value);
                match names {
                    Some(names) if value.environments().is_empty() => self
                        .domain
                        .join_all(names.into_iter().map(|name| quoted(&Code::Name(name)))),
                    _ => Part::AnyCode.into(),
                }
            }
            "any" | "list" | "pairlist" => {
                if value.may_be_anything() {
                    return Ok(Value::unknown());
                }
                let mut result = Value::impossible();
                for part in value.parts() {
                    let changed = match part {
                        Part::Constant(constant) if mode != "any" => {
                            Object::list(Contents::Ordered(self.elements_of_constant(constant)))
                                .into()
                        }
                        Part::Constant(constant)
                            if !matches!(constant.data, ValueData::List(_)) =>
                        {
                            if constant.attributes.is_empty() {
                                part.clone().into()
                            } else {
                                Value::plain()
                            }
                        }
                        Part::Code(_) | Part::AnyCode if mode != "any" => {
                            let held = self.element(&part.clone().into(), None)?;
                            unordered(held)
                        }
                        Part::Environment(_) if mode != "any" => {
                            let held = self.element(&part.clone().into(), None)?;
                            unordered(held)
                        }
                        Part::Object(object) => Object::list(object.contents.clone()).into(),
                        Part::Function(_) | Part::Installed(..) if mode != "any" => {
                            Object::list(Contents::Ordered(vec![(None, part.clone().into())]))
                                .into()
                        }
                        _ => part.clone().into(),
                    };
                    result = self.domain.join(&result, &changed);
                }
                result
            }
            "expression" => Value::unknown(),
            _ => Value::plain(),
        })
    }

    fn as_call(&mut self, value: &Value, site: &Site) -> Value {
        if value.may_be_anything() {
            return Value::unknown();
        }
        let mut result = Value::impossible();
        for part in value.parts() {
            let elements = match part {
                Part::Code(_) | Part::AnyCode => {
                    result = self.domain.join(&result, &part.clone().into());
                    continue;
                }
                Part::Constant(constant) => Some(self.elements_of_constant(constant)),
                Part::Object(object) => match &object.contents {
                    Contents::Ordered(elements) => Some(elements.clone()),
                    _ => None,
                },
                _ => None,
            };
            let code = elements.and_then(|elements| {
                let ((_, function), rest) = elements.split_first()?;
                Some(Code::Call(Arc::new(CodeCall {
                    function: code_held_by(function)?,
                    arguments: rest
                        .iter()
                        .map(|(name, value)| {
                            Some(CodeArgument {
                                name: name.clone(),
                                value: Some(code_held_by(value)?),
                            })
                        })
                        .collect::<Option<Vec<_>>>()?,
                    span: site.span.clone()?,
                })))
            });
            let made = match code {
                Some(code) => quoted(&code),
                None => Part::AnyCode.into(),
            };
            result = self.domain.join(&result, &made);
        }
        result
    }
}

fn unordered(held: Value) -> Value {
    Object::list(Contents::Mixed {
        fields: Default::default(),
        rest: held,
    })
    .into()
}

fn sole_index(keys: &[KnownValue]) -> Option<usize> {
    let [key] = keys else {
        return None;
    };
    let index = match &key.data {
        ValueData::Integer(values) => match values.as_slice() {
            [Some(value)] => i64::from(*value),
            _ => return None,
        },
        ValueData::Double(values) => match values.as_slice() {
            [value] if (1.0..1e6).contains(&value.value()) => value.value() as i64,
            _ => return None,
        },
        _ => return None,
    };
    usize::try_from(index).ok().filter(|index| *index > 0)
}

fn chosen(elements: &[(Option<Atom>, Value)], key: &KnownValue) -> Option<Contents> {
    let positions = match &key.data {
        ValueData::Integer(values) => values
            .iter()
            .map(|value| value.map(i64::from))
            .collect::<Option<Vec<_>>>()?,
        ValueData::Double(values) => values
            .iter()
            .map(|value| {
                let value = value.value();
                (value.fract() == 0.0 && value.abs() < 1e6).then_some(value as i64)
            })
            .collect::<Option<Vec<_>>>()?,
        ValueData::Character(names) => {
            let picked = names
                .iter()
                .map(|name| {
                    let name = name.as_ref()?;
                    elements
                        .iter()
                        .find(|(known, _)| known.as_ref() == Some(name))
                        .cloned()
                })
                .collect::<Option<Vec<_>>>()?;
            return Some(Contents::Ordered(picked));
        }
        _ => return None,
    };
    if positions.iter().all(|position| *position < 0) && !positions.is_empty() {
        return Some(Contents::Ordered(
            elements
                .iter()
                .zip(1i64..)
                .filter(|(_, position)| !positions.contains(&-position))
                .map(|(element, _)| element.clone())
                .collect(),
        ));
    }
    positions
        .iter()
        .map(|position| {
            let index = usize::try_from(*position).ok()?.checked_sub(1)?;
            elements.get(index).cloned()
        })
        .collect::<Option<Vec<_>>>()
        .map(Contents::Ordered)
}
