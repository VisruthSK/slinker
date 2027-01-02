use super::call::{Argument, Content};
use super::environment::EnvironmentId;
use super::failure::Function;
use super::stored::Imported;
use super::value::Owner;
use super::{Traced, Tracer};
use crate::package::{Atom, BindingName, PackageProvider};
use crate::syntax::code::{Code, CodeCall, FunctionCode};
use std::collections::{BTreeMap, BTreeSet};

const ENTER_COMPILED_CODE: [&str; 5] = [".C", ".Call", ".External", ".External2", ".Fortran"];
const EVALUATE_IN_PLACE: [&str; 15] = [
    "!",
    "&&",
    "(",
    "<-",
    "<<-",
    "=",
    "for",
    "if",
    "invisible",
    "repeat",
    "return",
    "switch",
    "while",
    "{",
    "||",
];
const CHANGE_A_FRAME: [&str; 8] = [
    "assign",
    "eval",
    "evalq",
    "list2env",
    "makeActiveBinding",
    "source",
    "sys.source",
    "within",
];
const SHOW_A_CALL: [&str; 3] = ["match.call", "substitute", "sys.call"];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Frames {
    AnyButTheRunningOne,
    AnyButThoseOfTheFunctionsItIsWrittenIn,
}

#[derive(Default)]
struct Mentioned {
    names: BTreeSet<Atom>,
    qualified: BTreeSet<(Atom, Atom)>,
}

impl Mentioned {
    fn in_function(function: &FunctionCode) -> Self {
        let mut mentioned = Self::default();
        mentioned.read_function(function);
        mentioned
    }

    fn read_function(&mut self, function: &FunctionCode) {
        self.read(&function.body);
        for default in defaults_of(function) {
            self.read(default);
        }
    }

    fn read(&mut self, code: &Code) {
        match code {
            Code::Name(name) | Code::Character(Some(name)) => {
                self.names.insert(name.clone());
            }
            Code::Function(function) => self.read_function(function),
            Code::Call(call) => {
                self.read(&call.function);
                let operator = name_called(call);
                if matches!(operator, Some("::" | ":::"))
                    && let (Some(package), Some(name)) = (word(call, 0), word(call, 1))
                {
                    self.qualified.insert((package, name));
                    return;
                }
                let read = if matches!(operator, Some("$" | "@")) {
                    1
                } else {
                    usize::MAX
                };
                for value in arguments_of(call).take(read) {
                    self.read(value);
                }
            }
            _ => {}
        }
    }
}

struct Writer<'a> {
    owner: Owner,
    outermost: &'a FunctionCode,
    frames: Frames,
    functions: BTreeMap<Atom, Vec<Option<&'a FunctionCode>>>,
}

impl<P: PackageProvider> Tracer<'_, P> {
    pub(super) fn reaches_an_outside_return(&mut self, function: &Function) -> Traced<bool> {
        self.reach_an_outside_return(vec![function.clone()])
    }

    pub(super) fn are_given_an_outside_return(
        &mut self,
        arguments: &[Argument],
        caller: EnvironmentId,
    ) -> Traced<bool> {
        let mut mentioned = Mentioned::default();
        for argument in arguments {
            if let Content::Waiting(promise) = &argument.content {
                mentioned.read(&promise.code);
            }
        }
        let owner = self.owner_of(caller);
        let given = self.functions_mentioned(owner, &mentioned)?;
        self.reach_an_outside_return(given.into_iter().collect())
    }

    fn reach_an_outside_return(&mut self, mut pending: Vec<Function>) -> Traced<bool> {
        let mut seen = pending.iter().cloned().collect::<BTreeSet<_>>();
        while let Some(next) = pending.pop() {
            if self.without_outside_return.contains(&next) {
                continue;
            }
            let Some(named) = self.functions_named_by(&next)? else {
                return Ok(true);
            };
            pending.extend(
                named
                    .iter()
                    .filter(|named| seen.insert((*named).clone()))
                    .cloned(),
            );
        }
        self.without_outside_return.extend(seen);
        Ok(false)
    }

    fn functions_named_by(
        &mut self,
        function: &Function,
    ) -> Traced<Option<std::sync::Arc<[Function]>>> {
        if let Some(known) = self.named_by.get(function) {
            return Ok(known.clone());
        }
        let named = self.read_functions_named_by(function)?;
        self.named_by.insert(function.clone(), named.clone());
        Ok(named)
    }

    fn read_functions_named_by(
        &mut self,
        function: &Function,
    ) -> Traced<Option<std::sync::Arc<[Function]>>> {
        let owner = function.0;
        let Some(closure) = self.installed_function(owner, &function.1)? else {
            return Ok(Some([].into()));
        };
        if makes_a_frame_return(
            owner,
            &closure.code,
            Frames::AnyButThoseOfTheFunctionsItIsWrittenIn,
        ) {
            return Ok(None);
        }
        let mut mentioned = Mentioned::in_function(&closure.code);
        if let Owner::Package(package) = owner
            && ENTER_COMPILED_CODE
                .iter()
                .any(|name| mentioned.names.contains(*name))
        {
            for component in &self.state.packages.index(package)?.dynlibs {
                if component.names_in_code.contains("return") {
                    return Ok(None);
                }
                mentioned.names.extend(
                    component
                        .names_in_code
                        .iter()
                        .map(|name| Atom::from(name.as_str())),
                );
            }
        }
        let named = self.functions_mentioned(owner, &mentioned)?;
        Ok(Some(named.into_iter().collect()))
    }

    fn functions_mentioned(
        &mut self,
        owner: Owner,
        mentioned: &Mentioned,
    ) -> Traced<BTreeSet<Function>> {
        let mut named = BTreeSet::new();
        for name in &mentioned.names {
            named.extend(self.installed_function_named(owner, name)?);
        }
        for (package, name) in &mentioned.qualified {
            if let Some(owner) = self.owner_named(package)? {
                let binding = match owner {
                    Owner::Package(package) => self
                        .state
                        .packages
                        .index(package)?
                        .exports
                        .get(name.as_str())
                        .cloned(),
                    Owner::Base => None,
                }
                .unwrap_or_else(|| BindingName::from(name.as_str()));
                named.extend(self.installed_function_named(owner, &binding)?);
            }
        }
        Ok(named)
    }

    fn installed_function_named(&mut self, owner: Owner, name: &str) -> Traced<Option<Function>> {
        if self.installed_function(owner, name)?.is_some() {
            return Ok(Some((owner, name.into())));
        }
        let Owner::Package(package) = owner else {
            return Ok(None);
        };
        match self.import_of(package, name)? {
            Imported::From(owner, binding) => self.installed_function_named(owner, &binding),
            Imported::Nothing => self.installed_function_named(Owner::Base, name),
            Imported::NativeSymbol | Imported::FromUnknown => Ok(None),
        }
    }
}

pub(super) fn makes_a_frame_return(owner: Owner, function: &FunctionCode, frames: Frames) -> bool {
    let mut functions = BTreeMap::new();
    find_functions(&function.body, &mut functions);
    Writer {
        owner,
        outermost: function,
        frames,
        functions,
    }
    .keeps_a_return_in(function)
}

impl Writer<'_> {
    fn keeps_a_return_in(&self, function: &FunctionCode) -> bool {
        self.keeps_a_return(&function.body, false)
            || defaults_of(function).any(|default| self.keeps_a_return(default, false))
    }

    fn keeps_a_return(&self, code: &Code, is_kept: bool) -> bool {
        let call = match code {
            Code::Name(name) | Code::Character(Some(name)) => return name == "return",
            Code::Function(function) => return self.keeps_a_return_in(function),
            Code::Call(call) => call,
            _ => return false,
        };
        let name = name_called(call);
        if name == Some("return") {
            return is_kept || arguments_of(call).any(|value| self.keeps_a_return(value, is_kept));
        }
        if matches!(name, Some("$" | "@")) {
            return arguments_of(call)
                .take(1)
                .any(|value| self.keeps_a_return(value, true));
        }
        if self.keeps_a_return(&call.function, is_kept) {
            return true;
        }
        let runs_in_place = name.is_some_and(|name| EVALUATE_IN_PLACE.contains(&name));
        arguments_of(call).enumerate().any(|(position, value)| {
            let is_kept = is_kept || !(runs_in_place || self.only_evaluates(call, position));
            self.keeps_a_return(value, is_kept)
        })
    }

    fn only_evaluates(&self, call: &CodeCall, position: usize) -> bool {
        let Some(name) = name_called(call) else {
            return false;
        };
        let Some(functions) = self.functions.get(name) else {
            return name == "delayedAssign"
                && (assigns_in_its_own_frame(call)
                    || self.frames == Frames::AnyButThoseOfTheFunctionsItIsWrittenIn
                        && self.evaluates_in_a_frame_it_is_written_in(call));
        };
        let are_in_order = call.arguments[..=position]
            .iter()
            .all(|argument| argument.value.is_some() && argument.name.is_none());
        are_in_order
            && functions.iter().all(|function| {
                function.is_some_and(|function| {
                    function.parameters[..function.parameters.len().min(position + 1)]
                        .iter()
                        .all(|parameter| parameter.name != "...")
                        && function.parameters.get(position).is_some_and(|parameter| {
                            self.is_only_evaluated(&parameter.name, &function.body, true)
                        })
                })
            })
    }

    fn evaluates_in_a_frame_it_is_written_in(&self, call: &CodeCall) -> bool {
        let named = call
            .arguments
            .iter()
            .find(|argument| argument.name.as_deref() == Some("eval.env"));
        let are_in_order = call
            .arguments
            .iter()
            .take(3)
            .all(|argument| argument.name.is_none());
        let environment = match named {
            Some(argument) => argument,
            None if are_in_order => match call.arguments.get(2) {
                Some(argument) => argument,
                None => return false,
            },
            None => return false,
        };
        let Some(Code::Name(variable)) = &environment.value else {
            return false;
        };
        let mentioned = Mentioned::in_function(self.outermost);
        self.functions
            .get(variable)
            .is_some_and(|assigned| assigned.len() == 1)
            && !self.functions.contains_key("environment")
            && !CHANGE_A_FRAME
                .iter()
                .any(|name| mentioned.names.contains(*name))
            && starts_by_keeping_its_frame(self.outermost, variable, call)
    }

    fn is_only_evaluated(&self, parameter: &str, code: &Code, is_in_place: bool) -> bool {
        match code {
            Code::Name(name) => {
                (is_in_place || name != parameter)
                    && !SHOW_A_CALL.contains(&name.as_str())
                    && (self.owner == Owner::Base || name != "environment")
            }
            Code::Character(Some(name)) => !SHOW_A_CALL.contains(&name.as_str()),
            Code::Function(function) => {
                self.is_only_evaluated(parameter, &function.body, false)
                    && defaults_of(function)
                        .all(|default| self.is_only_evaluated(parameter, default, false))
            }
            Code::Call(call) => {
                let is_in_place = is_in_place
                    && name_called(call).is_some_and(|name| EVALUATE_IN_PLACE.contains(&name));
                self.is_only_evaluated(parameter, &call.function, false)
                    && arguments_of(call)
                        .all(|value| self.is_only_evaluated(parameter, value, is_in_place))
            }
            _ => true,
        }
    }
}

fn assigns_in_its_own_frame(call: &CodeCall) -> bool {
    call.arguments.len() <= 2
        && call
            .arguments
            .iter()
            .all(|argument| match argument.name.as_deref() {
                None => argument.value.is_some(),
                Some(name) => matches!(name, "x" | "value"),
            })
}

fn starts_by_keeping_its_frame(function: &FunctionCode, variable: &str, within: &CodeCall) -> bool {
    let first = match &function.body {
        Code::Call(block) if name_called(block) == Some("{") => arguments_of(block).next(),
        _ => None,
    };
    if let Some(Code::Call(first)) = first
        && matches!(name_called(first), Some("<-" | "="))
        && matches!(arguments_of(first).next(), Some(Code::Name(name)) if name == variable)
        && let Some(Code::Call(value)) = arguments_of(first).nth(1)
        && name_called(value) == Some("environment")
        && value.arguments.is_empty()
    {
        return calls_in(&function.body).any(|call| call.span == within.span);
    }
    calls_in(&function.body).any(|call| {
        std::iter::once(&call.function)
            .chain(arguments_of(call))
            .any(|code| {
                matches!(code, Code::Function(inner)
                    if starts_by_keeping_its_frame(inner, variable, within))
            })
    })
}

fn calls_in(code: &Code) -> Box<dyn Iterator<Item = &CodeCall> + '_> {
    match code {
        Code::Call(call) => Box::new(
            std::iter::once(call.as_ref())
                .chain(calls_in(&call.function))
                .chain(arguments_of(call).flat_map(calls_in)),
        ),
        Code::Function(function) => Box::new(calls_in(&function.body)),
        _ => Box::new(std::iter::empty()),
    }
}

fn find_functions<'a>(
    code: &'a Code,
    functions: &mut BTreeMap<Atom, Vec<Option<&'a FunctionCode>>>,
) {
    match code {
        Code::Function(function) => {
            for parameter in &function.parameters {
                functions
                    .entry(parameter.name.clone())
                    .or_default()
                    .push(None);
            }
            find_functions(&function.body, functions);
            for default in defaults_of(function) {
                find_functions(default, functions);
            }
        }
        Code::Call(call) => {
            if matches!(name_called(call), Some("<-" | "<<-" | "=" | "for"))
                && let Some(name) = word(call, 0)
            {
                functions
                    .entry(name)
                    .or_default()
                    .push(match arguments_of(call).nth(1) {
                        Some(Code::Function(function)) => Some(function),
                        _ => None,
                    });
            }
            find_functions(&call.function, functions);
            for value in arguments_of(call) {
                find_functions(value, functions);
            }
        }
        _ => {}
    }
}

fn defaults_of(function: &FunctionCode) -> impl Iterator<Item = &Code> {
    function
        .parameters
        .iter()
        .filter_map(|parameter| parameter.default.as_ref())
}

fn arguments_of(call: &CodeCall) -> impl Iterator<Item = &Code> {
    call.arguments
        .iter()
        .filter_map(|argument| argument.value.as_ref())
}

fn name_called(call: &CodeCall) -> Option<&str> {
    match &call.function {
        Code::Name(name) | Code::Character(Some(name)) => Some(name.as_str()),
        _ => None,
    }
}

fn word(call: &CodeCall, position: usize) -> Option<Atom> {
    match call.arguments.get(position)?.value.as_ref()? {
        Code::Name(word) | Code::Character(Some(word)) => Some(word.clone()),
        _ => None,
    }
}
