use super::environment::EnvironmentId;
use super::outside_return::{Frames, makes_a_frame_return};
use super::value::{Owner, Part, Value};
use super::{Traced, Tracer};
use crate::package::{Atom, BindingName, PackageProvider};
use crate::syntax::code::{Code, CodeCall, FunctionCode};
use std::collections::BTreeSet;
use std::sync::Arc;

pub(super) type Function = (Owner, BindingName);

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
const CHANGE_OR_LEAVE_THE_FRAME: [&str; 10] = [
    "assign",
    "delayedAssign",
    "eval",
    "evalq",
    "list2env",
    "makeActiveBinding",
    "on.exit",
    "return",
    "source",
    "sys.source",
];

#[derive(Clone, Debug)]
pub(super) enum Ending {
    MayReturn,
    AlwaysFails(Vec<Resolved>),
}

#[derive(Clone, Debug)]
pub(super) struct Resolved {
    sought: Sought,
    found: Function,
}

#[derive(Clone, Debug)]
enum Sought {
    Visible(EnvironmentId, Atom),
    Exported(Owner, Atom),
    Member(Owner, Atom),
}

struct Search {
    running: Vec<Function>,
    met_itself: bool,
    resolved: Vec<Resolved>,
}

struct Scope<'a> {
    owner: Owner,
    names_of_its_own: &'a BTreeSet<Atom>,
}

impl<P: PackageProvider> Tracer<'_, P> {
    pub(super) fn may_survive_a_failure(&self) -> bool {
        self.is_watched
            || self.watchers > 0
            || self
                .frame
                .is_some_and(|frame| !self.frames[frame.0].on_exit.is_empty())
    }

    pub(super) fn where_errors_may_be_caught<T>(
        &mut self,
        run: impl FnOnce(&mut Self) -> Traced<T>,
    ) -> Traced<T> {
        self.handlers += 1;
        self.watchers += 1;
        let result = run(self)?;
        self.handlers -= 1;
        self.watchers -= 1;
        Ok(result)
    }

    pub(super) fn may_leave_otherwise(
        &mut self,
        owner: Owner,
        function: &Arc<FunctionCode>,
    ) -> bool {
        if let Some(known) = self.may_leave_otherwise.get(function) {
            return *known;
        }
        let may_leave = makes_a_frame_return(owner, function, Frames::AnyButTheRunningOne)
            || leaves_through_an_argument(&function.body, false)
            || function
                .parameters
                .iter()
                .filter_map(|parameter| parameter.default.as_ref())
                .any(|default| leaves_through_an_argument(default, true));
        self.may_leave_otherwise
            .insert(Arc::clone(function), may_leave);
        may_leave
    }

    pub(super) fn never_returns(&mut self, owner: Owner, name: &BindingName) -> Traced<bool> {
        let function = (owner, name.clone());
        let mut search = Search {
            running: Vec::new(),
            met_itself: false,
            resolved: Vec::new(),
        };
        Ok(self.always_fails(function.clone(), &mut search)?
            && !self.reaches_an_outside_return(&function)?)
    }

    fn always_fails(&mut self, function: Function, search: &mut Search) -> Traced<bool> {
        if function.0 == Owner::Base && function.1 == "stop" {
            return Ok(true);
        }
        match self.endings.get(&function).cloned() {
            Some(Ending::MayReturn) => return Ok(false),
            Some(Ending::AlwaysFails(resolved)) => {
                for known in &resolved {
                    if self.find(&known.sought)?.as_ref() != Some(&known.found) {
                        return Ok(false);
                    }
                }
                search.resolved.extend(resolved);
                return Ok(true);
            }
            None => {}
        }
        if search.running.contains(&function) {
            search.met_itself = true;
            return Ok(false);
        }
        let Some(closure) = self.installed_function(function.0, &function.1)? else {
            return Ok(false);
        };
        let mut names_of_its_own = BTreeSet::new();
        for parameter in &closure.code.parameters {
            names_of_its_own.insert(parameter.name.clone());
        }
        let may_change = names_assigned(&closure.code.body, &mut names_of_its_own)
            || closure
                .code
                .parameters
                .iter()
                .filter_map(|parameter| parameter.default.as_ref())
                .any(|default| names_assigned(default, &mut names_of_its_own));
        if may_change || self.may_leave_otherwise(function.0, &closure.code) {
            self.endings.insert(function, Ending::MayReturn);
            return Ok(false);
        }
        let outer_met = std::mem::take(&mut search.met_itself);
        let mark = search.resolved.len();
        search.running.push(function.clone());
        let scope = Scope {
            owner: function.0,
            names_of_its_own: &names_of_its_own,
        };
        let fails = self.fails(&closure.code.body, &scope, search)?;
        search.running.pop();
        if fails {
            let resolved = search.resolved[mark..].to_vec();
            self.endings.insert(function, Ending::AlwaysFails(resolved));
        } else if !search.met_itself || search.running.is_empty() {
            self.endings.insert(function, Ending::MayReturn);
        }
        search.met_itself |= outer_met;
        Ok(fails)
    }

    fn fails(&mut self, code: &Code, scope: &Scope<'_>, search: &mut Search) -> Traced<bool> {
        let Code::Call(call) = code else {
            return Ok(false);
        };
        let operand = |position: usize| {
            call.arguments
                .get(position)
                .and_then(|argument| argument.value.as_ref())
        };
        let called = match &call.function {
            Code::Name(name) if scope.names_of_its_own.contains(name) => return Ok(false),
            Code::Name(name) => Some(Sought::Visible(self.namespace(scope.owner), name.clone())),
            Code::Call(qualified) => self.qualified(qualified, scope, search)?,
            _ => None,
        };
        let Some(sought) = called else {
            return Ok(false);
        };
        let Some(called) = self.resolve(sought, search)? else {
            return Ok(false);
        };
        if called.0 == Owner::Base {
            let first_of = match called.1.as_str() {
                "{" => call.arguments.len(),
                "(" | "&&" | "||" => 1,
                "<-" | "=" | "<<-" => {
                    return match operand(1) {
                        Some(value) => self.fails(value, scope, search),
                        None => Ok(false),
                    };
                }
                "if" => {
                    if let Some(condition) = operand(0)
                        && self.fails(condition, scope, search)?
                    {
                        return Ok(true);
                    }
                    let (Some(held), Some(otherwise)) = (operand(1), operand(2)) else {
                        return Ok(false);
                    };
                    return Ok(
                        self.fails(held, scope, search)? && self.fails(otherwise, scope, search)?
                    );
                }
                _ => 0,
            };
            for position in 0..first_of {
                if let Some(code) = operand(position)
                    && self.fails(code, scope, search)?
                {
                    return Ok(true);
                }
            }
        }
        self.always_fails(called, search)
    }

    fn qualified(
        &mut self,
        call: &CodeCall,
        scope: &Scope<'_>,
        search: &mut Search,
    ) -> Traced<Option<Sought>> {
        let Code::Name(operator) = &call.function else {
            return Ok(None);
        };
        let word = |position: usize| match call.arguments.get(position)?.value.as_ref()? {
            Code::Name(word) | Code::Character(Some(word)) => Some(word.clone()),
            _ => None,
        };
        let (Some(package), Some(name)) = (word(0), word(1)) else {
            return Ok(None);
        };
        if scope.names_of_its_own.contains(operator) || !matches!(operator.as_str(), "::" | ":::") {
            return Ok(None);
        }
        let namespace = self.namespace(scope.owner);
        let is_base = self
            .resolve(Sought::Visible(namespace, operator.clone()), search)?
            .is_some_and(|(owner, _)| owner == Owner::Base);
        let Some(owner) = self.owner_named(&package)?.filter(|_| is_base) else {
            return Ok(None);
        };
        Ok(Some(if operator == "::" {
            Sought::Exported(owner, name)
        } else {
            Sought::Member(owner, name)
        }))
    }

    fn resolve(&mut self, sought: Sought, search: &mut Search) -> Traced<Option<Function>> {
        let found = self.find(&sought)?;
        if let Some(found) = found.clone() {
            search.resolved.push(Resolved { sought, found });
        }
        Ok(found)
    }

    fn find(&mut self, sought: &Sought) -> Traced<Option<Function>> {
        let value = match sought {
            Sought::Visible(environment, name) => self.lookup(*environment, name, true)?,
            Sought::Exported(owner, name) => self.exported_value(*owner, name)?,
            Sought::Member(owner, name) => self.member_of_namespace(*owner, name)?,
        };
        Ok(value.as_ref().and_then(sole_installed))
    }
}

fn sole_installed(value: &Value) -> Option<Function> {
    match value.parts() {
        [Part::Installed(owner, name)] if !value.may_be_anything() => Some((*owner, name.clone())),
        _ => None,
    }
}

fn leaves_through_an_argument(code: &Code, is_argument: bool) -> bool {
    let Code::Call(call) = code else {
        return false;
    };
    let name = match &call.function {
        Code::Name(name) | Code::Character(Some(name)) => Some(name.as_str()),
        _ => None,
    };
    if name == Some("on.exit")
        || is_argument && matches!(name, Some("return" | "break" | "next"))
        || leaves_through_an_argument(&call.function, is_argument)
    {
        return true;
    }
    let is_argument = is_argument || name.is_none_or(|name| !EVALUATE_IN_PLACE.contains(&name));
    call.arguments
        .iter()
        .filter_map(|argument| argument.value.as_ref())
        .any(|value| leaves_through_an_argument(value, is_argument))
}

fn names_assigned(code: &Code, names: &mut BTreeSet<Atom>) -> bool {
    let Code::Call(call) = code else {
        return matches!(code, Code::Name(name) if CHANGE_OR_LEAVE_THE_FRAME.contains(&name.as_str()));
    };
    if let Code::Name(name) | Code::Character(Some(name)) = &call.function {
        if CHANGE_OR_LEAVE_THE_FRAME.contains(&name.as_str()) {
            return true;
        }
        if matches!(name.as_str(), "<-" | "<<-" | "=" | "for")
            && let Some(target) = call
                .arguments
                .first()
                .and_then(|argument| argument.value.as_ref())
                .and_then(variable_changed)
        {
            names.insert(target);
        }
    }
    let changes = names_assigned(&call.function, names);
    call.arguments
        .iter()
        .filter_map(|argument| argument.value.as_ref())
        .fold(changes, |changes, value| {
            names_assigned(value, names) || changes
        })
}

fn variable_changed(target: &Code) -> Option<Atom> {
    match target {
        Code::Name(name) | Code::Character(Some(name)) => Some(name.clone()),
        Code::Call(call) => variable_changed(call.arguments.first()?.value.as_ref()?),
        _ => None,
    }
}
