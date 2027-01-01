use super::call::{Matched, Site, all_names};
use super::dispatch::{Fallback, Generic};
use super::environment::{
    Argument, Content, Current, EnvironmentId, FrameId, Missing, Openness, Place,
};
use super::stored::constant_code;
use super::value::{Closure, Contents, Object, Owner, Part, Truth, Value};
use super::{Finding, Traced, Tracer};
use crate::package::{Atom, KnownValue, PackageProvider, ValueData};
use crate::syntax::code::{Code, CodeArgument, CodeCall};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

const SUBSTITUTIONS: usize = 12;

impl<P: PackageProvider> Tracer<'_, P> {
    pub(super) fn evaluate(&mut self, code: &Code, environment: EnvironmentId) -> Traced<Value> {
        match code {
            Code::Null => Ok(Value::null()),
            Code::Logical(value) => Ok(plain(ValueData::Logical(vec![*value]))),
            Code::Integer(value) => Ok(plain(ValueData::Integer(vec![*value]))),
            Code::Double(value) => Ok(plain(ValueData::Double(vec![*value]))),
            Code::Character(value) => Ok(plain(ValueData::Character(vec![value.clone()]))),
            Code::Name(name) => self.variable(name, environment),
            Code::Function(function) => {
                let label = match self.frame {
                    Some(frame) => format!("function in {}", self.frames[frame.0].label).into(),
                    None => "function".into(),
                };
                Ok(Part::Function(Arc::new(Closure {
                    code: Arc::clone(function),
                    environment,
                    label,
                    classes: Vec::new(),
                    attributes: Value::impossible(),
                }))
                .into())
            }
            Code::Call(call) => self.evaluate_call(call, environment),
        }
    }

    fn variable(&mut self, name: &Atom, environment: EnvironmentId) -> Traced<Value> {
        if name.is_empty() {
            return Ok(Value::impossible());
        }
        if let Some(position) = name
            .strip_prefix("..")
            .and_then(|digits| digits.parse::<usize>().ok())
        {
            let dots = self.dots(environment);
            let spread = dots
                .iter()
                .any(|argument| matches!(argument.content, Content::AnyNumberOf(_)));
            if spread {
                let values = self.argument_values(&dots)?;
                return Ok(self.domain.join_all(values));
            }
            return match position.checked_sub(1).and_then(|index| dots.get(index)) {
                Some(argument) => self.argument_value(argument),
                None => Ok(Value::impossible()),
            };
        }
        match self.lookup(environment, name, false)? {
            Some(value) => Ok(value),
            None => {
                self.report(Finding::UnknownCode(
                    format!("the unknown variable `{name}`").into(),
                ));
                Ok(self.unfollowed())
            }
        }
    }

    fn evaluate_call(&mut self, call: &Arc<CodeCall>, environment: EnvironmentId) -> Traced<Value> {
        let running = self.site_running.replace(call.span.clone());
        let result = self.evaluate_call_here(call, environment);
        self.site_running = running;
        self.stop_if_unclean()?;
        result
    }

    fn evaluate_call_here(
        &mut self,
        call: &Arc<CodeCall>,
        environment: EnvironmentId,
    ) -> Traced<Value> {
        let function = match &call.function {
            Code::Name(name) | Code::Character(Some(name)) => {
                match self.lookup(environment, name, true)? {
                    Some(function) => function,
                    None => {
                        self.report(Finding::UnknownFunction(name.clone()));
                        return Ok(self.unfollowed());
                    }
                }
            }
            other => self.evaluate(other, environment)?,
        };
        if let [Part::Installed(Owner::Base, name)] = function.parts()
            && !function.may_be_anything()
            && let Some(value) = self.special_form(name, call, environment)?
        {
            return Ok(value);
        }
        let arguments = self.arguments_of(&call.arguments, environment);
        self.call_value(&function, &arguments, environment, &Site::of(call))
    }

    pub(super) fn special_form(
        &mut self,
        name: &str,
        call: &Arc<CodeCall>,
        environment: EnvironmentId,
    ) -> Traced<Option<Value>> {
        let operand = |position: usize| {
            call.arguments
                .get(position)
                .and_then(|argument| argument.value.as_ref())
        };
        let value = match name {
            "{" => {
                let mut value = Value::null();
                for argument in &call.arguments {
                    let Some(code) = &argument.value else {
                        continue;
                    };
                    value = self.evaluate(code, environment)?;
                    if value.is_impossible() {
                        break;
                    }
                }
                value
            }
            "(" => match operand(0) {
                Some(code) => self.evaluate(code, environment)?,
                None => Value::impossible(),
            },
            "if" => {
                let Some(condition) = operand(0) else {
                    return Ok(Some(Value::impossible()));
                };
                let truth = self.evaluate(condition, environment)?.truth();
                let mut ways = Vec::new();
                if truth.may_hold {
                    ways.push(operand(1).cloned());
                }
                if truth.may_fail {
                    ways.push(operand(2).cloned());
                }
                self.branches(environment, &ways)?
            }
            "for" => {
                let (Some(Code::Name(variable)), Some(over), Some(body)) =
                    (operand(0), operand(1), operand(2))
                else {
                    return Ok(None);
                };
                let over = self.evaluate(over, environment)?;
                if over.is_impossible() {
                    return Ok(Some(over));
                }
                let element = self.element(&over, None)?;
                self.in_loop(call, environment, |tracer| {
                    if !element.is_impossible() {
                        tracer.assign(environment, variable, &element)?;
                        tracer.evaluate(body, environment)?;
                    }
                    Ok(())
                })?;
                Value::null()
            }
            "while" => {
                let (Some(condition), Some(body)) = (operand(0), operand(1)) else {
                    return Ok(None);
                };
                let mut may_end = true;
                self.in_loop(call, environment, |tracer| {
                    let truth = tracer.evaluate(condition, environment)?.truth();
                    may_end = truth.may_fail || leaves_loop(body);
                    if truth.may_hold {
                        tracer.evaluate(body, environment)?;
                    }
                    Ok(())
                })?;
                if may_end {
                    Value::null()
                } else {
                    Value::impossible()
                }
            }
            "repeat" => {
                let Some(body) = operand(0) else {
                    return Ok(None);
                };
                self.in_loop(call, environment, |tracer| {
                    tracer.evaluate(body, environment)?;
                    Ok(())
                })?;
                if leaves_loop(body) {
                    Value::null()
                } else {
                    Value::impossible()
                }
            }
            "break" | "next" => {
                self.exits += 1;
                Value::impossible()
            }
            "return" => {
                let value = match operand(0) {
                    Some(code) => self.evaluate(code, environment)?,
                    None => Value::null(),
                };
                if value.is_impossible() {
                    return Ok(Some(value));
                }
                self.exits += 1;
                match self.frame_of(environment) {
                    Some(frame) => {
                        if self.frame != Some(frame) {
                            self.exits_elsewhere += 1;
                        }
                        self.leave_frame(frame, &value);
                    }
                    None => return Ok(Some(value)),
                }
                Value::impossible()
            }
            "quote" => match operand(0) {
                Some(code) => quoted(code),
                None => quoted(&Code::Name("".into())),
            },
            "declare" => Value::null(),
            "~" => Object {
                classes: vec!["formula".into()],
                contents: Contents::Unlisted(Value::unknown()),
                attributes: environment.into(),
            }
            .into(),
            "expression" => Object::list(Contents::Ordered(
                call.arguments
                    .iter()
                    .filter_map(|argument| {
                        Some((argument.name.clone(), quoted(argument.value.as_ref()?)))
                    })
                    .collect(),
            ))
            .into(),
            "&&" => self.short_circuit(operand(0), operand(1), environment, true)?,
            "||" => self.short_circuit(operand(0), operand(1), environment, false)?,
            "missing" => match operand(0) {
                Some(Code::Name(name) | Code::Character(Some(name))) => {
                    self.is_missing(name, environment)
                }
                _ => return Ok(None),
            },
            "substitute" => self.substitute(call, environment)?,
            "on.exit" => {
                self.record_on_exit(call, environment);
                Value::null()
            }
            "switch" => self.switch(call, environment)?,
            "<-" | "=" | "<<-" => {
                let (Some(target), Some(value)) = (operand(0), operand(1)) else {
                    return Ok(None);
                };
                let value = self.evaluate(value, environment)?;
                if !value.is_impossible() {
                    self.assign_to(target, &value, environment, name == "<<-")?;
                }
                value
            }
            "$" | "@" => {
                let (Some(object), Some(member)) = (operand(0), operand(1)) else {
                    return Ok(None);
                };
                let member = match member {
                    Code::Name(name) | Code::Character(Some(name)) => Value::string(name.clone()),
                    other => self.evaluate(other, environment)?,
                };
                let object = self.evaluate(object, environment)?;
                self.call_primitive(
                    name,
                    &[Argument::known(object), Argument::known(member)],
                    environment,
                    &Site::of(call),
                )?
            }
            "::" | ":::" => {
                let (
                    Some(Code::Name(package) | Code::Character(Some(package))),
                    Some(Code::Name(member) | Code::Character(Some(member))),
                ) = (operand(0), operand(1))
                else {
                    return Ok(None);
                };
                self.package_member(package, member, name == "::")?
            }
            "UseMethod" => self.use_method(call, environment)?,
            "NextMethod" => {
                let arguments = self.arguments_of(&call.arguments, environment);
                let extra = arguments.into_iter().skip(2).collect();
                self.call_next_method(environment, extra, &Site::of(call))?
            }
            ".Internal" => {
                let Some(Code::Call(inner)) = operand(0) else {
                    return Ok(None);
                };
                let Code::Name(function) = &inner.function else {
                    return Ok(None);
                };
                let arguments = self.arguments_of(&inner.arguments, environment);
                self.internal(function, &arguments, environment, &Site::of(call))?
            }
            _ => return Ok(None),
        };
        Ok(Some(value))
    }

    fn branches(&mut self, environment: EnvironmentId, ways: &[Option<Code>]) -> Traced<Value> {
        self.alternatives += usize::from(ways.len() > 1);
        let before = self.environments.state(environment);
        let mut after = None;
        let mut result = Value::impossible();
        for way in ways {
            self.environments.restore(environment, before.clone());
            let value = match way {
                Some(code) => self.evaluate_branch(code, environment)?,
                None => Value::null(),
            };
            if value.is_impossible() {
                continue;
            }
            result = self.domain.join(&result, &value);
            let state = self.environments.state(environment);
            after = Some(match after {
                Some(merged) => state.merge(&self.domain, &merged),
                None => state,
            });
        }
        self.environments
            .restore(environment, after.unwrap_or(before));
        self.alternatives -= usize::from(ways.len() > 1);
        Ok(result)
    }

    fn evaluate_branch(&mut self, code: &Code, environment: EnvironmentId) -> Traced<Value> {
        let mark = self.log.len();
        let exits = (self.exits, self.exits_elsewhere);
        let value = self.in_doubt(|tracer| tracer.evaluate(code, environment))?;
        if value.is_impossible()
            && (self.exits, self.exits_elsewhere) == exits
            && self.handlers == 0
        {
            self.mark_failed(mark);
        }
        self.notice_findings(mark);
        Ok(value)
    }

    fn in_loop(
        &mut self,
        call: &CodeCall,
        environment: EnvironmentId,
        body: impl FnOnce(&mut Self) -> Traced<()>,
    ) -> Traced<()> {
        let mut names = BTreeSet::new();
        assigned_names(call, &mut names);
        self.environments.forget_current(environment, &names);
        let before = self.environments.state(environment);
        self.alternatives += 1;
        body(self)?;
        self.alternatives -= 1;
        let after = self.environments.state(environment);
        self.environments
            .restore(environment, after.merge(&self.domain, &before));
        self.environments.forget_current(environment, &names);
        Ok(())
    }

    fn short_circuit(
        &mut self,
        left: Option<&Code>,
        right: Option<&Code>,
        environment: EnvironmentId,
        continues_when: bool,
    ) -> Traced<Value> {
        let (Some(left), Some(right)) = (left, right) else {
            return Ok(Value::impossible());
        };
        let left = self.evaluate(left, environment)?;
        if left.is_impossible() {
            return Ok(left);
        }
        let left = with_missing_logical(&left);
        let (continues, stops) = if continues_when {
            (left.may_hold, left.may_fail)
        } else {
            (left.may_fail, left.may_hold)
        };
        let stopped = if stops {
            Value::logical(!continues_when)
        } else {
            Value::impossible()
        };
        if !continues {
            return Ok(stopped);
        }
        let before = self.environments.state(environment);
        self.alternatives += usize::from(stops);
        let right = self.evaluate_branch(right, environment)?;
        self.alternatives -= usize::from(stops);
        if stops {
            let state = if right.is_impossible() {
                before
            } else {
                self.environments
                    .state(environment)
                    .merge(&self.domain, &before)
            };
            self.environments.restore(environment, state);
        }
        let right = Value::from(with_missing_logical(&right));
        Ok(self.domain.join(&stopped, &right))
    }

    fn is_missing(&self, name: &Atom, environment: EnvironmentId) -> Value {
        let Some(id) = self.frame_of(environment) else {
            return Value::either();
        };
        if name == "..." {
            let dots = self.dots(environment);
            let any_number = dots
                .iter()
                .any(|argument| matches!(argument.content, Content::AnyNumberOf(_)));
            return if any_number {
                Value::either()
            } else {
                Value::logical(dots.is_empty())
            };
        }
        let missing = self.missing_in(id, name, true, &mut BTreeSet::new());
        match missing {
            Missing::Always => Value::logical(true),
            Missing::Never => Value::logical(false),
            Missing::Sometimes => Value::either(),
        }
    }

    pub(super) fn missing_under(
        &self,
        name: &Atom,
        environment: EnvironmentId,
        seen: &mut BTreeSet<(FrameId, Atom)>,
    ) -> Missing {
        match self.environments.get(environment).place {
            Place::Frame(frame)
                if !name.starts_with("..") && seen.insert((frame, name.clone())) =>
            {
                self.missing_in(frame, name, false, seen)
            }
            _ => Missing::Sometimes,
        }
    }

    fn missing_in(
        &self,
        id: FrameId,
        name: &Atom,
        counts_defaults: bool,
        seen: &mut BTreeSet<(FrameId, Atom)>,
    ) -> Missing {
        let environment = self.frames[id.0].environment;
        let current = self.environments.current_value(environment, name);
        let held = match current {
            Some(_) => self.environments.get(environment),
            None => self.environments.get_with_bindings(environment),
        };
        let may_be_the_empty_symbol = |value: &Value| {
            value.may_be_anything()
                || value.parts().iter().any(|part| match part {
                    Part::AnyCode => true,
                    Part::Code(Code::Name(name)) => name.is_empty(),
                    _ => false,
                })
        };
        let once_assigned = |value: &Value| {
            if may_be_the_empty_symbol(value) {
                Missing::Sometimes
            } else {
                Missing::Never
            }
        };
        if let Some(Current::Value(value)) = &current {
            return once_assigned(value);
        }
        let holds_more =
            held.openness == Openness::MayHoldAnything || !held.under_unknown_names.is_impossible();
        let Some(binding) = held.bindings.get(name).filter(|_| !holds_more).cloned() else {
            return Missing::Sometimes;
        };
        let mut ways = Vec::new();
        if current.is_none() && !binding.value.is_same_as(&binding.argument) {
            ways.push(once_assigned(&binding.value));
        }
        if binding.may_be_missing {
            ways.push(Missing::Always);
        }
        if !binding.argument.is_impossible() {
            ways.push(Missing::Never);
        }
        ways.extend(binding.slots.iter().map(|slot| slot.marks.missing));
        for promise in &binding.promises {
            let is_default = promise.environment == environment && promise.frame == Some(id);
            ways.push(match &promise.code {
                _ if is_default && counts_defaults => Missing::Always,
                Code::Name(name) => self.missing_under(name, promise.environment, seen),
                _ => Missing::Never,
            });
        }
        ways.into_iter()
            .reduce(Missing::or)
            .unwrap_or(Missing::Sometimes)
    }

    fn record_on_exit(&mut self, call: &CodeCall, environment: EnvironmentId) {
        let Some(id) = self.frame_of(environment) else {
            return;
        };
        let code = call
            .arguments
            .iter()
            .find(|argument| {
                argument
                    .name
                    .as_ref()
                    .is_none_or(|name| name == "expr" || name.is_empty())
            })
            .and_then(|argument| argument.value.clone());
        if let Some(code) = code
            && !self.frames[id.0].on_exit.contains(&code)
        {
            self.frames[id.0].on_exit.push(code);
        }
    }

    fn switch(&mut self, call: &CodeCall, environment: EnvironmentId) -> Traced<Value> {
        let Some(chosen) = call
            .arguments
            .first()
            .and_then(|argument| argument.value.as_ref())
        else {
            return Ok(Value::impossible());
        };
        let chosen = self.evaluate(chosen, environment)?;
        if chosen.is_impossible() {
            return Ok(chosen);
        }
        let alternatives = &call.arguments[1..];
        if alternatives.iter().any(
            |alternative| matches!(&alternative.value, Some(Code::Name(name)) if name == "..."),
        ) {
            self.report(Finding::UnknownCode("switch(...)".into()));
            return Ok(self.unfollowed());
        }
        let following = |position: usize| {
            alternatives[position..]
                .iter()
                .find_map(|alternative| alternative.value.clone())
        };
        let is_named = |alternative: &CodeArgument, wanted: &str| {
            alternative.name.as_ref().is_some_and(|name| name == wanted)
        };
        let default = || {
            alternatives
                .iter()
                .position(|alternative| {
                    alternative.name.as_ref().is_none_or(|name| name.is_empty())
                })
                .and_then(following)
        };
        let mut ways = Vec::new();
        let mut is_open = chosen.may_be_anything();
        for part in chosen.parts() {
            let Part::Constant(value) = part else {
                is_open = true;
                continue;
            };
            ways.push(match &value.data {
                ValueData::Character(strings) => match strings.as_slice() {
                    [Some(wanted)] => alternatives
                        .iter()
                        .position(|alternative| is_named(alternative, wanted))
                        .and_then(following)
                        .or_else(default),
                    _ => default(),
                },
                ValueData::Integer(numbers) => match numbers.as_slice() {
                    [Some(number)] => usize::try_from(*number)
                        .ok()
                        .and_then(|number| number.checked_sub(1))
                        .filter(|position| *position < alternatives.len())
                        .and_then(following),
                    _ => None,
                },
                _ => {
                    is_open = true;
                    continue;
                }
            });
        }
        if is_open {
            ways = (0..alternatives.len())
                .map(following)
                .chain([None])
                .collect();
        }
        let mut distinct = Vec::<Option<Code>>::new();
        for way in ways {
            if !distinct.contains(&way) {
                distinct.push(way);
            }
        }
        self.branches(environment, &distinct)
    }

    fn use_method(&mut self, call: &CodeCall, environment: EnvironmentId) -> Traced<Value> {
        let arguments = self.arguments_of(&call.arguments, environment);
        let Some(id) = self.frame_of(environment) else {
            return self.unknown_call(&arguments, &Site::of(call));
        };
        let matched = self.matched(&["generic", "object"], &arguments);
        let generics = self
            .given_value(&matched, "generic")?
            .and_then(|generic| generic.only_strings());
        let Some(generics) = generics else {
            let value = self.unknown_call(&arguments, &Site::of(call))?;
            self.leave_frame(id, &value);
            return Ok(Value::impossible());
        };
        let passed = self.passed_to(id).to_vec();
        let object = match matched.given.get("object") {
            Some(object) => self.argument_value(&object.clone())?,
            None => self.dispatched_object(id)?,
        };
        let callers = self.callers_of(id);
        let owner = self.owner_of(environment);
        self.exits += 1;
        for caller in callers {
            for generic in &generics {
                let value = self.dispatch(
                    &Generic {
                        name: generic,
                        owner,
                        fallback: Fallback::DefaultMethod,
                        position: 0,
                    },
                    &object,
                    &passed,
                    caller,
                    &Site::of(call),
                )?;
                if !value.is_impossible() {
                    self.leave_frame(id, &value);
                }
            }
        }
        Ok(Value::impossible())
    }

    fn dispatched_object(&mut self, id: FrameId) -> Traced<Value> {
        let environment = self.frames[id.0].environment;
        match self.frames[id.0].first_parameter.clone() {
            Some(name) if name == "..." => {
                let dots = self.dots(environment);
                match dots.first() {
                    Some(first) => self.argument_value(first),
                    None => Ok(Value::null()),
                }
            }
            Some(name) => Ok(self
                .own_value(environment, &name)?
                .unwrap_or_else(Value::null)),
            None => Ok(Value::null()),
        }
    }

    pub(super) fn assign(
        &mut self,
        environment: EnvironmentId,
        name: &Atom,
        value: &Value,
    ) -> Traced<()> {
        self.run_active_binding(environment, name, &[Argument::known(value.clone())])?;
        let held = self.environments.get(environment);
        let is_local = held
            .flow
            .as_ref()
            .is_some_and(|flow| flow.promises_running == 0)
            && self
                .frame
                .is_some_and(|frame| self.frames[frame.0].environment == environment);
        match held.place {
            Place::Global | Place::Base => {
                self.report(Finding::Effect("<-".into()));
            }
            Place::Outside => {
                self.report(Finding::UnknownCode(
                    format!("an assignment to `{name}` in an unknown environment").into(),
                ));
                return Ok(());
            }
            _ => {}
        }
        if is_local {
            self.environments
                .assign_now(&self.domain, environment, name, value);
        } else {
            self.environments
                .assign_sometime(&self.domain, environment, name, value);
        }
        Ok(())
    }

    fn assign_above(
        &mut self,
        environment: EnvironmentId,
        name: &Atom,
        value: &Value,
    ) -> Traced<()> {
        let parent = self.environments.get(environment).parent;
        self.assign_where_bound(parent, name, value)
    }

    pub(super) fn assign_where_bound(
        &mut self,
        start: Option<EnvironmentId>,
        name: &Atom,
        value: &Value,
    ) -> Traced<()> {
        let mut next = start;
        while let Some(environment) = next {
            let is_top = matches!(
                self.environments.get(environment).place,
                Place::Base | Place::Global | Place::Outside | Place::Empty
            );
            if is_top || self.own_value(environment, name)?.is_some() {
                self.assign(environment, name, value)?;
                if is_top || self.is_certain(environment, name) {
                    return Ok(());
                }
            }
            next = self.environments.get(environment).parent;
        }
        let global = self.global();
        self.assign(global, name, value)
    }

    fn assign_to(
        &mut self,
        target: &Code,
        value: &Value,
        environment: EnvironmentId,
        above: bool,
    ) -> Traced<()> {
        let call = match target {
            Code::Name(name) | Code::Character(Some(name)) => {
                if above {
                    self.assign_above(environment, name, value)?;
                } else {
                    self.assign(environment, name, value)?;
                }
                return Ok(());
            }
            Code::Call(call) => call,
            _ => {
                self.report(Finding::UnknownCode(self.text(target)));
                return Ok(());
            }
        };
        let Some(inner) = call
            .arguments
            .first()
            .and_then(|argument| argument.value.as_ref())
        else {
            return Ok(());
        };
        let start = if above {
            self.environments
                .get(environment)
                .parent
                .unwrap_or(environment)
        } else {
            environment
        };
        let object = self.evaluate(inner, start)?;
        if object.is_impossible() {
            return Ok(());
        }
        let function = match &call.function {
            Code::Name(name) | Code::Character(Some(name)) => {
                let name = format!("{name}<-");
                self.lookup(environment, &name, true)?
            }
            Code::Call(qualified) => match qualified.arguments.as_slice() {
                [
                    CodeArgument {
                        value: Some(Code::Name(package) | Code::Character(Some(package))),
                        ..
                    },
                    CodeArgument {
                        value: Some(Code::Name(member) | Code::Character(Some(member))),
                        ..
                    },
                ] => Some(self.package_member(package, &format!("{member}<-"), false)?),
                _ => None,
            },
            _ => None,
        };
        let Some(function) = function else {
            self.report(Finding::UnknownFunction(self.text(target)));
            return Ok(());
        };
        let names_a_member =
            matches!(&call.function, Code::Name(name) if name == "$" || name == "@");
        let mut arguments = vec![Argument::known(object.clone())];
        if names_a_member
            && let Some(Code::Name(member)) = call
                .arguments
                .get(1)
                .and_then(|argument| argument.value.as_ref())
        {
            arguments.push(Argument::known(Value::string(member.clone())));
        } else {
            arguments.extend(self.arguments_of(&call.arguments[1..], environment));
        }
        arguments.push(Argument::named("value", value.clone()));
        let replaced = self.call_value(&function, &arguments, environment, &Site::of(call))?;
        if replaced.is_impossible() {
            return Ok(());
        }
        let only_changes_an_environment =
            object.only_environments().is_some() && object.is_same_as(&replaced);
        if only_changes_an_environment {
            return Ok(());
        }
        self.assign_to(inner, &replaced, environment, above)
    }

    pub(super) fn package_member(
        &mut self,
        package: &str,
        member: &str,
        exported: bool,
    ) -> Traced<Value> {
        let found = match self.owner_named(package)? {
            Some(owner) => {
                self.require_methods_of(owner)?;
                if exported {
                    self.exported_value(owner, member)?
                } else {
                    self.member_of_namespace(owner, member)?
                }
            }
            None => None,
        };
        Ok(match found {
            Some(value) => value,
            None => {
                self.report(Finding::UnknownFunction(
                    format!("{package}::{member}").into(),
                ));
                self.unfollowed()
            }
        })
    }

    fn substitute(&mut self, call: &CodeCall, environment: EnvironmentId) -> Traced<Value> {
        let arguments = self.arguments_of(&call.arguments, environment);
        let matched = Matched::new(["expr", "env"], &arguments, |_| Value::unknown());
        let expression = matched
            .given
            .get("expr")
            .and_then(|argument| self.code_of(argument));
        let Some(expression) = expression else {
            return Ok(Value::unknown());
        };
        let from = match matched.given.get("env") {
            None => environment,
            Some(argument) => {
                let held = self.argument_value(&argument.clone())?;
                match held.only_environments().as_deref() {
                    Some([only]) => *only,
                    _ => return Ok(self.substitute_from_list(&expression, &held)),
                }
            }
        };
        let place = &self.environments.get(from).place;
        if matches!(place, Place::Global) {
            return Ok(quoted(&expression));
        }
        if !matches!(place, Place::Frame(_) | Place::Created(..))
            || self.environments.get(from).openness != Openness::Closed
        {
            return Ok(Value::unknown());
        }
        let mut names = BTreeSet::new();
        all_names(&expression, &mut names);
        let mut replacements = Vec::new();
        for name in &names {
            if name == "..." {
                continue;
            }
            match self.codes_bound_to(from, name) {
                Some(codes) if codes.is_empty() => {}
                Some(codes) => replacements.push((name.clone(), codes)),
                None => return Ok(Value::unknown()),
            }
        }
        let dots = if names.contains("...") {
            let dots = self.environments.get(from).dots.clone();
            match dots {
                None => None,
                Some(dots) => {
                    let codes = dots
                        .iter()
                        .map(|argument| {
                            Some(CodeArgument {
                                name: argument.name.clone(),
                                value: match &argument.content {
                                    Content::Empty => None,
                                    _ => Some(self.code_of(argument)?),
                                },
                            })
                        })
                        .collect::<Option<Vec<_>>>();
                    match codes {
                        Some(codes) => Some(codes),
                        None => return Ok(Value::unknown()),
                    }
                }
            }
        } else {
            None
        };
        let ways = replacements
            .iter()
            .map(|(_, codes)| codes.len())
            .product::<usize>();
        if ways > SUBSTITUTIONS {
            return Ok(Value::unknown());
        }
        let mut result = Value::impossible();
        for mut way in 0..ways {
            let mut chosen = BTreeMap::new();
            for (name, codes) in &replacements {
                chosen.insert(name.clone(), codes[way % codes.len()].clone());
                way /= codes.len();
            }
            let code = replaced(&expression, &chosen, dots.as_deref());
            result = self.domain.join(&result, &quoted(&code));
        }
        Ok(result)
    }

    fn substitute_from_list(&mut self, expression: &Code, held: &Value) -> Value {
        let mut names = BTreeSet::new();
        all_names(expression, &mut names);
        let [part] = held.parts() else {
            return Value::unknown();
        };
        let elements = match part {
            Part::Constant(value) => self.elements_of_constant(value),
            Part::Object(object) => match &object.contents {
                Contents::Ordered(elements) => elements.clone(),
                _ => return Value::unknown(),
            },
            _ => return Value::unknown(),
        };
        if held.may_be_anything() {
            return Value::unknown();
        }
        let mut chosen = BTreeMap::new();
        for (name, value) in elements {
            let Some(name) = name.filter(|name| names.contains(name)) else {
                continue;
            };
            match code_held_by(&value) {
                Some(code) => chosen.insert(name, code),
                None => return Value::unknown(),
            };
        }
        quoted(&replaced(expression, &chosen, None))
    }

    fn codes_bound_to(&self, environment: EnvironmentId, name: &Atom) -> Option<Vec<Code>> {
        let current = self.environments.current_value(environment, name);
        let held = self.environments.get_with_bindings(environment);
        let Some(binding) = held.bindings.get(name) else {
            return Some(Vec::new());
        };
        if !binding.slots.is_empty() {
            return None;
        }
        let value = match current {
            Some(Current::Value(value)) => return Some(vec![code_held_by(&value)?]),
            Some(Current::Argument) => &binding.argument,
            None => &binding.value,
        };
        let mut codes = binding
            .promises
            .iter()
            .map(|promise| promise.code.clone())
            .collect::<Vec<_>>();
        if !value.is_impossible() {
            if value.may_be_anything() {
                return None;
            }
            for part in value.parts() {
                codes.push(code_held_by(&part.clone().into())?);
            }
        }
        if binding.may_be_missing && !codes.is_empty() {
            codes.push(Code::Name(name.clone()));
        }
        Some(codes)
    }
}

fn plain(data: ValueData) -> Value {
    KnownValue::plain(data).into()
}

pub(super) fn quoted(code: &Code) -> Value {
    match code {
        Code::Null => Value::null(),
        Code::Logical(value) => plain(ValueData::Logical(vec![*value])),
        Code::Integer(value) => plain(ValueData::Integer(vec![*value])),
        Code::Double(value) => plain(ValueData::Double(vec![*value])),
        Code::Character(value) => plain(ValueData::Character(vec![value.clone()])),
        Code::Name(_) | Code::Call(_) | Code::Function(_) => Part::Code(code.clone()).into(),
    }
}

pub(super) fn code_held_by(value: &Value) -> Option<Code> {
    if value.may_be_anything() {
        return None;
    }
    match value.parts() {
        [Part::Code(code)] => Some(code.clone()),
        [Part::Constant(value)] => constant_code(value),
        _ => None,
    }
}

fn with_missing_logical(value: &Value) -> Truth {
    let mut truth = value.truth();
    let may_be_missing = value.parts().iter().any(|part| {
        matches!(part, Part::Constant(value) if matches!(&value.data, ValueData::Logical(values) if values.first() == Some(&None)))
    });
    if may_be_missing {
        truth.may_hold = true;
        truth.may_fail = true;
    }
    truth
}

fn leaves_loop(code: &Code) -> bool {
    match code {
        Code::Call(call) => {
            matches!(&call.function, Code::Name(name) if name == "break")
                || leaves_loop(&call.function)
                || call
                    .arguments
                    .iter()
                    .filter_map(|argument| argument.value.as_ref())
                    .any(leaves_loop)
        }
        _ => false,
    }
}

fn assigned_names(call: &CodeCall, names: &mut BTreeSet<Atom>) {
    if let Code::Name(function) = &call.function {
        let mut target = call
            .arguments
            .first()
            .and_then(|argument| argument.value.as_ref());
        if matches!(function.as_str(), "<-" | "=" | "for") {
            while let Some(Code::Call(inner)) = target {
                target = inner
                    .arguments
                    .first()
                    .and_then(|argument| argument.value.as_ref());
            }
            if let Some(Code::Name(name) | Code::Character(Some(name))) = target {
                names.insert(name.clone());
            }
        }
    }
    for code in call
        .arguments
        .iter()
        .filter_map(|argument| argument.value.as_ref())
        .chain([&call.function])
    {
        if let Code::Call(inner) = code {
            assigned_names(inner, names);
        }
    }
}

fn replaced(code: &Code, chosen: &BTreeMap<Atom, Code>, dots: Option<&[CodeArgument]>) -> Code {
    match code {
        Code::Name(name) => chosen.get(name).cloned().unwrap_or_else(|| code.clone()),
        Code::Call(call) => {
            let mut arguments = Vec::new();
            for argument in &call.arguments {
                match (&argument.value, dots) {
                    (Some(Code::Name(name)), Some(dots)) if name == "..." => {
                        arguments.extend_from_slice(dots);
                    }
                    (value, _) => arguments.push(CodeArgument {
                        name: argument.name.clone(),
                        value: value.as_ref().map(|value| replaced(value, chosen, dots)),
                    }),
                }
            }
            Code::Call(Arc::new(CodeCall {
                function: replaced(&call.function, chosen, dots),
                arguments,
                span: call.span.clone(),
            }))
        }
        Code::Function(function) => Code::Function(Arc::new(crate::syntax::code::FunctionCode {
            parameters: function.parameters.clone(),
            body: replaced(&function.body, chosen, dots),
            span: function.span.clone(),
        })),
        _ => code.clone(),
    }
}
