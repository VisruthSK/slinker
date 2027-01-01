use super::arguments::{matched_arg_index, matched_static_arg};
use super::call::{ResolvedCall, ResolvedCallee};
use super::parse_cache::ParseState;
use super::reflection::{NamespaceUseObservation, ProcessObservation};
use super::resolution::{BindingTarget, ReferenceUse, Resolution};
use super::s4::FunctionUse;
use super::state::AnalyzerState;
use crate::Result;
use crate::analysis::{EdgeKind, Need, RejectCode};
use crate::package::{
    Atom, BindingName, EnvironmentLabel, PackageId, PackageProvider, PackageRole,
};
use crate::syntax::{
    CallId, CallSite, CallableName, FunctionSource, NamespaceUseKind, ReturnedFrame,
    ReturnedFunctions, SourceKey, StaticArg, StaticEnvironment,
};

const UNESTABLISHED_TARGET: &str = "namespace-value target is not established";

enum NamespaceTarget {
    Package(PackageId),
    Base,
    Complete,
    Frame(Vec<Atom>),
    Unproved,
}
pub(super) fn changed_root_binding(name: &str) -> bool {
    matches!(
        name,
        crate::ir::ROOT_RUNTIME_BINDING | crate::ir::ROOT_ON_LOAD_BINDING | ".onLoad"
    )
}

fn fetched_function(fact: &ResolvedCall, provider: &str) -> Option<CallableName> {
    let (formals, binding): (&[&str], _) = match (provider, fact.name()?.as_str()) {
        ("base", "getExportedValue") => (&["ns", "name"], "name"),
        ("utils", "getFromNamespace") => (&["x", "ns", "pos", "envir"], "x"),
        _ => return None,
    };
    let text = |formal| match matched_static_arg(fact.syntax(), formals, formal)? {
        StaticArg::String(text) => Some(text.clone()),
        _ => None,
    };
    Some(CallableName {
        package: Some(text("ns")?.as_str().into()),
        name: text(binding)?.as_str().into(),
    })
}

enum NamespaceAction {
    Read(String),
    Exists(String),
    Write(Option<String>),
    Supported,
    Names,
    Enumerate,
    Escape,
}

fn argument_action(call: &CallSite, index: usize, name: &str) -> NamespaceAction {
    let (formals, environment): (&[&str], &str) = match name {
        "get" => (&["x", "pos", "envir", "mode", "inherits"], "envir"),
        "get0" => (&["x", "envir", "mode", "inherits", "ifnotfound"], "envir"),
        "exists" => (
            &["x", "where", "envir", "frame", "mode", "inherits"],
            "envir",
        ),
        "as.list" | "as.list.environment" => (&["x"], "x"),
        "ls" | "objects" => (
            &["name", "pos", "envir", "all.names", "pattern", "sorted"],
            "envir",
        ),
        "mget" => (&["x", "envir", "mode", "ifnotfound", "inherits"], "envir"),
        "eapply" => (&["env", "FUN", "...", "all.names", "USE.NAMES"], "env"),
        "assign" => (
            &["x", "value", "pos", "envir", "inherits", "immediate"],
            "envir",
        ),
        "unlockBinding" | "lockBinding" => (&["sym", "env"], "env"),
        "makeActiveBinding" => (&["sym", "fun", "env"], "env"),
        "registerS3method" => (&["genname", "class", "method", "envir"], "envir"),
        "getNamespaceName"
        | "getNamespaceVersion"
        | "getNamespaceInfo"
        | "getNamespaceExports"
        | "isNamespace"
        | "environmentName" => {
            return if index == 0 {
                NamespaceAction::Supported
            } else {
                NamespaceAction::Escape
            };
        }
        "getFromNamespace" | "assignInNamespace" | "getExportedValue" => {
            return NamespaceAction::Escape;
        }
        _ => return NamespaceAction::Escape,
    };
    let selected = matched_arg_index(call, formals, environment) == Some(index);
    let positional = match name {
        "get" | "assign" => matched_arg_index(call, formals, "pos") == Some(index),
        "exists" => matched_arg_index(call, formals, "where") == Some(index),
        "ls" | "objects" => {
            matched_arg_index(call, formals, "name") == Some(index)
                || matched_arg_index(call, formals, "pos") == Some(index)
        }
        _ => false,
    };
    if !selected && !positional {
        return NamespaceAction::Escape;
    }
    match name {
        "get" | "get0" | "exists" => match matched_static_arg(call, formals, "x") {
            Some(StaticArg::String(binding)) if name == "exists" => {
                NamespaceAction::Exists(binding.as_str().into())
            }
            Some(StaticArg::String(binding)) => NamespaceAction::Read(binding.as_str().into()),
            _ => NamespaceAction::Escape,
        },
        "ls" | "objects" => NamespaceAction::Names,
        "as.list" | "as.list.environment" | "mget" | "eapply" => NamespaceAction::Enumerate,
        "assign" | "unlockBinding" | "makeActiveBinding" => {
            let name =
                matched_static_arg(call, formals, formals[0]).and_then(|value| match value {
                    StaticArg::String(name) => Some(name.as_str().to_owned()),
                    _ => None,
                });
            NamespaceAction::Write(name)
        }
        _ => NamespaceAction::Supported,
    }
}

impl<P: PackageProvider> AnalyzerState<P> {
    pub(super) fn settle_skipped_values(&self) {
        let uncertain = self.dynamic_names.lock().uncertain_values();
        for value in uncertain {
            let node = self.need_node(&Need::Activation {
                package: value.package,
            });
            let reason = if value.is_imported {
                "is imported"
            } else {
                "may be replaced by a function at run time"
            };
            self.diagnostic(
                node,
                value.package,
                None,
                RejectCode::SemanticAmbiguity,
                format!(
                    "`{0}` is a value and R calls the base function instead, but the value {reason}, so slinker cannot tell which function `{0}()` runs",
                    value.name
                ),
                None,
            );
        }
    }

    pub(super) fn settle_namespace_mutations(&self) -> Result<()> {
        let mutations = self.reflection.lock().take_unproved_mutations();
        for mutation in mutations {
            let call = &mutation.call;
            let (formals, destination): (&[&str], &[&str]) = match call.callee.as_str() {
                "assign" => (
                    &["x", "value", "pos", "envir", "inherits", "immediate"],
                    &["envir", "pos"],
                ),
                "delayedAssign" => (&["x", "value", "eval.env", "assign.env"], &["assign.env"]),
                "makeActiveBinding" => (&["sym", "fun", "env"], &["env"]),
                "unlockBinding" => (&["sym", "env"], &["env"]),
                "assignInNamespace" => (&["x", "value", "ns", "pos", "envir"], &["ns"]),
                _ => continue,
            };
            let matched = oak_semantic::arguments::match_arguments(
                call.arguments
                    .iter()
                    .map(|argument| argument.name.as_deref()),
                formals,
                oak_semantic::arguments::MatchScope::Signature,
            );
            let mut safe = false;
            if let Ok(matched) = matched {
                let target = destination.iter().find_map(|name| {
                    formals
                        .iter()
                        .position(|formal| formal == name)
                        .and_then(|position| matched.argument(position))
                });
                if call.callee == "assignInNamespace" {
                    if let Some(StaticArg::String(package)) =
                        target.and_then(|argument| call.static_arg(argument))
                        && let Some(package) = self.program_package(mutation.package, package)?
                        && !self.packages.is_external(package)
                        && let Some(StaticArg::String(name)) =
                            matched_static_arg(call, formals, "x")
                        && name != crate::ir::ROOT_RUNTIME_BINDING
                        && name != crate::ir::ROOT_ON_LOAD_BINDING
                    {
                        self.reflection.lock().written_callables.push((
                            package,
                            name.as_str().into(),
                            call.span.in_source(mutation.source),
                        ));
                        safe = true;
                    }
                } else if let Some(target) = target {
                    let target_fact = call.arg_span(target).and_then(|span| {
                        self.calls
                            .lock()
                            .values()
                            .find(|fact| {
                                fact.source == mutation.source
                                    && &fact.syntax().span == span
                                    && fact.base()
                                    && fact.name().is_some_and(|name| {
                                        matches!(
                                            name.as_str(),
                                            "new.env"
                                                | "globalenv"
                                                | "emptyenv"
                                                | "environment"
                                                | "parent.frame"
                                        )
                                    })
                            })
                            .cloned()
                    });
                    if let Some(fact) = target_fact {
                        safe = fact.name().is_some_and(|name| {
                            matches!(name.as_str(), "new.env" | "globalenv" | "emptyenv")
                                || name == "environment" && fact.syntax().arg_count() == 0
                        });
                        if fact.name().is_some_and(|name| name == "parent.frame")
                            && fact.syntax().arg_count() == 0
                        {
                            let callable = super::s3::CallableId {
                                package: mutation.package,
                                binding: mutation.binding.as_str().into(),
                            };
                            let coverage = self.invocations.lock();
                            safe = !coverage.coverage(&callable).pending()
                                && !coverage.coverage(&callable).open()
                                && self
                                    .calls
                                    .lock()
                                    .values()
                                    .filter(|call| {
                                        call.target().is_some_and(|target| {
                                            super::s3::callable_target(target).as_ref()
                                                == Some(&callable)
                                        })
                                    })
                                    .all(|call| {
                                        call.syntax().phase == crate::syntax::EvalPhase::Runtime
                                            && call.syntax().scope.0 != 0
                                    });
                        }
                    }
                    if !safe
                        && call
                            .arg_binding(target)
                            .is_none_or(|binding| binding.defining_scope.0 == 0)
                        && let Some(StaticArg::Symbol(name)) = call.static_arg(target)
                        && let Some(binding) =
                            self.image(mutation.package)?.bindings.get(name.as_str())
                    {
                        safe = binding
                            .object
                            .environment
                            .as_ref()
                            .is_some_and(|environment| {
                                matches!(environment, EnvironmentLabel::InstalledPrivate(_))
                            });
                    }
                } else if matches!(call.callee.as_str(), "assign" | "delayedAssign") {
                    // The established R defaults write the current call frame, not its enclosure.
                    let name = matched_static_arg(call, formals, formals[0]);
                    let protected = match name {
                        Some(StaticArg::String(name)) => {
                            matches!(name.as_str(), "if" | "return" | "stop" | "q" | "quit")
                                || self.calls.lock().values().any(|fact| {
                                    fact.base()
                                        && fact.syntax().qualification.is_none()
                                        && fact.source == mutation.source
                                        && fact.name().is_some_and(|callee| callee == name.as_str())
                                })
                        }
                        _ => true,
                    };
                    safe = !protected;
                }
            }
            if !safe {
                self.diagnostic(mutation.node, mutation.package, Some(&mutation.binding), RejectCode::EnvironmentMutation,
                    "namespace or frame mutation has no established stable callee and binding target", Some(call.span.in_source(mutation.source)));
            }
        }
        let written_callables = std::mem::take(&mut self.reflection.lock().written_callables);
        for (package, binding, span) in written_callables {
            if self.packages.role(package) == PackageRole::Linked
                && self.packages.is_special_to_compiler(&binding)
                && !self.image(package)?.bindings.contains_key(&binding)
            {
                self.diagnostic(self.need_node(&Need::Binding { package, binding: binding.clone() }), package, Some(&binding), RejectCode::SemanticAmbiguity,
                    format!("`{binding}` is created after R has compiled the package's functions with its own `{binding}`"), Some(span.clone()));
            }
            self.dynamic_names.lock().observe_store(binding.clone());
            if self.s3.lock().requires_stability(&super::s3::CallableId {
                package,
                binding: binding.clone(),
            }) {
                self.diagnostic(self.need_node(&Need::Binding { package, binding: binding.clone() }), package, Some(&binding), RejectCode::SemanticAmbiguity,
                    "namespace write invalidates the installed generic's dispatch and argument contract", Some(span));
            }
        }
        Ok(())
    }

    fn namespace_target(&self, observation: &NamespaceUseObservation) -> Result<NamespaceTarget> {
        Ok(match &observation.usage.target {
            StaticEnvironment::Unproved => {
                let declared = observation
                    .declared_names
                    .iter()
                    .flatten()
                    .map(|name| self.program_package(observation.owner, name))
                    .collect::<Result<Vec<_>>>()?;
                if !declared.is_empty()
                    && declared.iter().all(|package| {
                        package.is_some_and(|package| self.packages.is_external(package))
                    })
                {
                    NamespaceTarget::Complete
                } else {
                    NamespaceTarget::Unproved
                }
            }
            StaticEnvironment::Namespace(name) if name == "base" => NamespaceTarget::Base,
            StaticEnvironment::Namespace(name) => self
                .program_package(observation.owner, name)?
                .map_or(NamespaceTarget::Unproved, NamespaceTarget::Package),
            StaticEnvironment::TopLevel => self.enclosing_namespace(observation)?,
            StaticEnvironment::Enclosure(sources) => {
                let mut targets = sources
                    .iter()
                    .map(|source| match source {
                        FunctionSource::Named(callable) => {
                            self.named_function_target(observation, callable)
                        }
                        FunctionSource::Returned(call) => {
                            self.returned_function_target(observation, call)
                        }
                        FunctionSource::Member(call, member) => {
                            Ok(self.returned_member_target(observation, call, member))
                        }
                        FunctionSource::OwnMember(member) => {
                            let origin = {
                                let parses = self.parses.lock();
                                parses.sources().origin(&observation.source).clone()
                            };
                            Ok(member_frame(
                                self.returned_frame(&(observation.owner, origin.key)),
                                member,
                            ))
                        }
                        FunctionSource::TopLevel => {
                            self.environment_target(observation.environment.clone())
                        }
                    })
                    .collect::<Result<Vec<_>>>()?
                    .into_iter();
                let first = targets.next().unwrap_or(NamespaceTarget::Unproved);
                targets.fold(first, |known, target| match (known, target) {
                    (NamespaceTarget::Frame(mut names), NamespaceTarget::Frame(other)) => {
                        names.retain(|name| other.contains(name));
                        NamespaceTarget::Frame(names)
                    }
                    (NamespaceTarget::Package(known), NamespaceTarget::Package(other))
                        if known == other =>
                    {
                        NamespaceTarget::Package(known)
                    }
                    (NamespaceTarget::Base, NamespaceTarget::Base) => NamespaceTarget::Base,
                    (NamespaceTarget::Complete, NamespaceTarget::Complete) => {
                        NamespaceTarget::Complete
                    }
                    _ => NamespaceTarget::Unproved,
                })
            }
        })
    }

    fn peer_target(
        &self,
        observation: &NamespaceUseObservation,
        peer: Option<&CallId>,
        observations: &[NamespaceUseObservation],
    ) -> Result<NamespaceTarget> {
        let Some(peer) = peer else {
            return Ok(NamespaceTarget::Unproved);
        };
        let Some(fact) = self
            .calls
            .lock()
            .get(&(observation.source, peer.clone()))
            .cloned()
        else {
            return Ok(NamespaceTarget::Unproved);
        };
        if let Some(package) = self.rlang_namespace(observation.owner, &fact)? {
            return Ok(NamespaceTarget::Package(package));
        }
        if !fact.base() {
            return Ok(NamespaceTarget::Unproved);
        }
        if fact.name().is_some_and(|name| name == "topenv") && fact.syntax().arg_count() == 0 {
            return self.enclosing_namespace(observation);
        }
        observations
            .iter()
            .find(|other| other.source == observation.source && &other.usage.producer == peer)
            .map_or(Ok(NamespaceTarget::Unproved), |other| {
                self.namespace_target(other)
            })
    }

    fn rlang_namespace(&self, owner: PackageId, fact: &ResolvedCall) -> Result<Option<PackageId>> {
        let ResolvedCallee::Established {
            target: Resolution::Static(BindingTarget::External { package, binding }),
            ..
        } = fact.callee()
        else {
            return Ok(None);
        };
        if self.packages.name(*package) != "rlang" || binding != "ns_env" {
            return Ok(None);
        }
        match matched_static_arg(fact.syntax(), &["x"], "x") {
            Some(StaticArg::String(name)) => self.program_package(owner, name),
            _ => Ok(None),
        }
    }

    fn is_known_namespace(
        &self,
        observation: &NamespaceUseObservation,
        peer: Option<&CallId>,
        observations: &[NamespaceUseObservation],
    ) -> Result<bool> {
        Ok(matches!(
            self.peer_target(observation, peer, observations)?,
            NamespaceTarget::Package(_)
        ))
    }

    fn is_external_namespace(
        &self,
        observation: &NamespaceUseObservation,
        peer: Option<&CallId>,
        observations: &[NamespaceUseObservation],
    ) -> Result<bool> {
        Ok(match self.peer_target(observation, peer, observations)? {
            NamespaceTarget::Base => true,
            NamespaceTarget::Package(package) => self.packages.is_external(package),
            _ => false,
        })
    }

    fn enclosing_namespace(
        &self,
        observation: &NamespaceUseObservation,
    ) -> Result<NamespaceTarget> {
        let image = self.image(observation.owner)?;
        let mut environment = observation.environment.clone();
        let mut seen = std::collections::HashSet::new();
        while seen.insert(environment.clone()) {
            if matches!(environment, EnvironmentLabel::Namespace(_)) {
                return self.environment_target(environment);
            }
            let Some(private) = image.private_environment(&environment) else {
                break;
            };
            environment = private.parent.clone();
        }
        Ok(NamespaceTarget::Unproved)
    }

    fn environment_target(&self, environment: EnvironmentLabel) -> Result<NamespaceTarget> {
        Ok(match environment {
            EnvironmentLabel::Namespace(name) if name == "base" => NamespaceTarget::Base,
            EnvironmentLabel::Namespace(name) => self
                .packages
                .resolve(&name)?
                .map_or(NamespaceTarget::Unproved, NamespaceTarget::Package),
            EnvironmentLabel::Base => NamespaceTarget::Base,
            EnvironmentLabel::InstalledPrivate(_) | EnvironmentLabel::Empty => {
                NamespaceTarget::Complete
            }
            _ => NamespaceTarget::Unproved,
        })
    }

    fn named_function_target(
        &self,
        observation: &NamespaceUseObservation,
        callable: &CallableName,
    ) -> Result<NamespaceTarget> {
        let owner = observation.owner;
        let image = self.image(owner)?;
        let resolved =
            self.declared_callable_resolution(owner, &image, &observation.environment, callable)?;
        if matches!(&resolved, Resolution::Static(BindingTarget::Base))
            || matches!(&resolved, Resolution::Static(BindingTarget::External { package, .. }) if self.packages.name(*package) == "base")
        {
            return Ok(NamespaceTarget::Base);
        }
        let closure = match resolved {
            Resolution::Static(
                BindingTarget::Namespace { package, binding }
                | BindingTarget::Imported { package, binding }
                | BindingTarget::External { package, binding },
            ) => self
                .image(package)?
                .bindings
                .get(binding.as_str())
                .and_then(|binding| binding.object.closure.as_ref())
                .cloned(),
            Resolution::Static(BindingTarget::Private {
                package,
                environment,
                binding,
            }) => self
                .image(package)?
                .private_binding(&environment, &binding)
                .and_then(|binding| binding.object.closure.as_ref())
                .cloned(),
            _ => None,
        };
        closure.map_or(Ok(NamespaceTarget::Unproved), |closure| {
            self.environment_target(closure.environment)
        })
    }

    fn returned_function_target(
        &self,
        observation: &NamespaceUseObservation,
        call: &CallId,
    ) -> Result<NamespaceTarget> {
        let fact = self
            .calls
            .lock()
            .get(&(observation.source, call.clone()))
            .cloned();
        let Some(ResolvedCallee::Established {
            target: Resolution::Static(target),
            ..
        }) = fact.as_ref().map(|fact| fact.callee())
        else {
            return Ok(NamespaceTarget::Unproved);
        };
        let provider = match target {
            BindingTarget::Base => Some("base".into()),
            BindingTarget::External { package, .. } => Some(self.packages.name(*package)),
            _ => None,
        };
        if let Some(provider) = provider
            && let Some(callable) = fact
                .as_ref()
                .and_then(|fact| fetched_function(fact, &provider))
        {
            return self.named_function_target(observation, &callable);
        }
        Ok(self
            .returned_frame_of(target)
            .filter(|frame| frame.functions == ReturnedFunctions::Closure)
            .map_or(NamespaceTarget::Unproved, |frame| {
                NamespaceTarget::Frame(frame.writable)
            }))
    }

    fn returned_member_target(
        &self,
        observation: &NamespaceUseObservation,
        call: &CallId,
        member: &Atom,
    ) -> NamespaceTarget {
        let fact = self
            .calls
            .lock()
            .get(&(observation.source, call.clone()))
            .cloned();
        let Some(ResolvedCallee::Established {
            target: Resolution::Static(target),
            ..
        }) = fact.as_ref().map(|fact| fact.callee())
        else {
            return NamespaceTarget::Unproved;
        };
        member_frame(self.returned_frame_of(target), member)
    }

    pub(super) fn returns_own_closure(
        &self,
        source: crate::syntax::SourceId,
        call: &CallId,
    ) -> bool {
        let fact = self.calls.lock().get(&(source, call.clone())).cloned();
        match fact.as_ref().map(|fact| fact.callee()) {
            Some(ResolvedCallee::Established {
                target: Resolution::Static(target),
                ..
            }) => self
                .returned_frame_of(target)
                .is_some_and(|frame| frame.functions == ReturnedFunctions::Closure),
            _ => false,
        }
    }

    fn returned_frame_of(&self, target: &BindingTarget) -> Option<ReturnedFrame> {
        let key = match target {
            BindingTarget::Namespace { package, binding }
            | BindingTarget::Imported { package, binding } => {
                (*package, SourceKey::Binding(binding.clone()))
            }
            BindingTarget::Private {
                package,
                environment,
                binding,
            } => (
                *package,
                SourceKey::private(environment.clone(), binding.clone()),
            ),
            _ => return None,
        };
        self.returned_frame(&key)
    }

    fn returned_frame(&self, key: &(PackageId, SourceKey)) -> Option<ReturnedFrame> {
        match self.parses.lock().state(key) {
            Some(ParseState::Parsed(parsed)) => parsed
                .expressions
                .first()
                .and_then(|expression| expression.returned_frame.clone()),
            Some(ParseState::Blocked) | None => None,
        }
    }

    fn use_active_binding(
        &self,
        observation: &NamespaceUseObservation,
        package: PackageId,
        name: &str,
    ) -> bool {
        let binding = BindingName::from(name);
        if !self.dependencies.lock().is_active(package, &binding) {
            return false;
        }
        self.require_binding_at(
            observation.node,
            Need::Binding { package, binding },
            EdgeKind::Lexical,
            "namespace value uses this active binding".into(),
            Some(observation.usage.span.in_source(observation.source)),
            ReferenceUse::Unrecorded,
        );
        true
    }

    pub(super) fn settle_namespace_uses(&self) -> Result<bool> {
        let observations = std::mem::take(&mut self.reflection.lock().namespace_uses);
        let mut added = false;
        for observation in &observations {
            let usage = &observation.usage;
            let is_answered = self
                .questions
                .lock()
                .answered_namespaces
                .contains(&(observation.source, usage.producer.clone()));
            if is_answered {
                continue;
            }
            let Some(producer) = self
                .calls
                .lock()
                .get(&(observation.source, usage.producer.clone()))
                .cloned()
            else {
                continue;
            };
            if !producer.base() {
                continue;
            }
            let action = match &usage.operation {
                NamespaceUseKind::Read { binding, accessor } => {
                    if self
                        .calls
                        .lock()
                        .get(&(observation.source, accessor.clone()))
                        .is_some_and(|call| call.base())
                    {
                        NamespaceAction::Read(binding.as_str().into())
                    } else {
                        NamespaceAction::Escape
                    }
                }
                NamespaceUseKind::Write(binding) => {
                    NamespaceAction::Write(Some(binding.as_str().into()))
                }
                NamespaceUseKind::Metadata | NamespaceUseKind::Alias => NamespaceAction::Supported,
                NamespaceUseKind::Escape => NamespaceAction::Escape,
                NamespaceUseKind::Argument { call, index, peer } => {
                    let Some(consumer) = self
                        .calls
                        .lock()
                        .get(&(observation.source, call.clone()))
                        .cloned()
                    else {
                        continue;
                    };
                    if !consumer.base() {
                        NamespaceAction::Escape
                    } else if consumer.name().is_some_and(|name| name == "identical") && *index < 2
                    {
                        let paired = match self.namespace_target(observation)? {
                            NamespaceTarget::Base => true,
                            NamespaceTarget::Package(package)
                                if self.packages.is_external(package) =>
                            {
                                true
                            }
                            NamespaceTarget::Package(_) => {
                                self.is_known_namespace(observation, peer.as_ref(), &observations)?
                            }
                            NamespaceTarget::Unproved => self.is_external_namespace(
                                observation,
                                peer.as_ref(),
                                &observations,
                            )?,
                            NamespaceTarget::Complete | NamespaceTarget::Frame(_) => false,
                        };
                        if paired {
                            NamespaceAction::Supported
                        } else {
                            NamespaceAction::Escape
                        }
                    } else {
                        argument_action(
                            consumer.syntax(),
                            *index,
                            consumer.name().map_or("", |name| name.as_str()),
                        )
                    }
                }
            };
            if matches!(&action, NamespaceAction::Write(_))
                && let NamespaceUseKind::Argument { call, .. } = &usage.operation
            {
                self.reflection
                    .lock()
                    .prove_mutation(call.span.in_source(observation.source));
            }
            let target = self.namespace_target(observation)?;
            if observation.only_describes_errors
                && matches!(target, NamespaceTarget::Unproved)
                && !matches!(action, NamespaceAction::Write(_))
            {
                continue;
            }
            if let (NamespaceTarget::Package(package), NamespaceAction::Write(Some(name))) =
                (&target, &action)
            {
                let assigns = match &usage.operation {
                    NamespaceUseKind::Argument { call, .. } => self
                        .calls
                        .lock()
                        .get(&(observation.source, call.clone()))
                        .is_some_and(|call| call.name().is_some_and(|name| name == "assign")),
                    _ => true,
                };
                if assigns && self.use_active_binding(observation, *package, name) {
                    added = true;
                }
            }
            let mut problem: Option<String> = None;
            match (target, action) {
                (NamespaceTarget::Base, NamespaceAction::Write(_)) => {
                    problem =
                        Some("writes a platform namespace; semantic callees are not stable".into());
                }
                (NamespaceTarget::Base, NamespaceAction::Read(name)) => self.evaluator_value(
                    observation.node,
                    observation.owner,
                    None,
                    &Resolution::Static(BindingTarget::Base),
                    &name,
                    &usage.span.in_source(observation.source),
                ),
                (NamespaceTarget::Base | NamespaceTarget::Complete, _) => {}
                (NamespaceTarget::Package(package), NamespaceAction::Write(name)) => {
                    if self.packages.is_external(package) {
                        problem = Some(
                            "writes an External namespace; semantic callees are not stable".into(),
                        );
                    } else if name.as_deref().is_none_or(|name| {
                        name == crate::ir::ROOT_RUNTIME_BINDING
                            || name == crate::ir::ROOT_ON_LOAD_BINDING
                    }) {
                        problem =
                            Some("namespace mutation has no established binding target".into());
                    } else if let Some(name) = name {
                        let assigns_a_function = match &usage.operation {
                            NamespaceUseKind::Argument { call, .. } => {
                                self.calls
                                    .lock()
                                    .get(&(observation.source, call.clone()))
                                    .is_some_and(|call| {
                                        call.name().is_some_and(|name| name == "assign")
                                            && matched_arg_index(
                                                call.syntax(),
                                                &[
                                                    "x",
                                                    "value",
                                                    "pos",
                                                    "envir",
                                                    "inherits",
                                                    "immediate",
                                                ],
                                                "value",
                                            )
                                            .is_some_and(|value| {
                                                call.syntax().arguments[value].is_function_literal
                                            })
                                    })
                            }
                            _ => false,
                        };
                        let span = usage.span.in_source(observation.source);
                        let mut reflection = self.reflection.lock();
                        if !assigns_a_function {
                            reflection.replace_with_possible_text(
                                package,
                                name.as_str().into(),
                                ProcessObservation {
                                    node: observation.node,
                                    package: observation.owner,
                                    binding: observation.binding.clone(),
                                    operation: format!("{name} <- ..."),
                                    span: span.clone(),
                                },
                            );
                        }
                        reflection
                            .written_callables
                            .push((package, name.into(), span));
                    }
                }
                (NamespaceTarget::Package(package), action)
                    if self.packages.role(package) == PackageRole::External =>
                {
                    let function = match action {
                        NamespaceAction::Read(name) => Some(name.into()),
                        NamespaceAction::Escape | NamespaceAction::Enumerate => None,
                        _ => continue,
                    };
                    self.observe_external_use(
                        package,
                        FunctionUse {
                            node: observation.node,
                            package: observation.owner,
                            binding: Some(observation.binding.as_str().into()),
                            function,
                            span: Some(usage.span.in_source(observation.source)),
                        },
                    );
                }
                (_, NamespaceAction::Supported) => {}
                (NamespaceTarget::Frame(_), NamespaceAction::Read(_))
                    if matches!(&usage.operation, NamespaceUseKind::Read { .. }) => {}
                (NamespaceTarget::Frame(writable), NamespaceAction::Write(Some(name)))
                    if matches!(&usage.operation, NamespaceUseKind::Write(_))
                        && writable.iter().any(|known| known.as_str() == name) => {}
                (NamespaceTarget::Frame(_), NamespaceAction::Write(_)) => {
                    problem = Some(
                        "changes a variable of a function call whose value slinker relies on"
                            .into(),
                    );
                }
                (
                    NamespaceTarget::Frame(_),
                    NamespaceAction::Read(_) | NamespaceAction::Exists(_),
                ) => {
                    problem =
                        Some("looks up a name from the environment of a function call".into());
                }
                (NamespaceTarget::Unproved, NamespaceAction::Exists(name))
                    if name != crate::ir::ROOT_RUNTIME_BINDING
                        && name != crate::ir::ROOT_ON_LOAD_BINDING =>
                {
                    self.reflection
                        .lock()
                        .unestablished_lookups
                        .push(ProcessObservation {
                            node: observation.node,
                            package: observation.owner,
                            binding: observation.binding.clone(),
                            operation: UNESTABLISHED_TARGET.into(),
                            span: usage.span.in_source(observation.source),
                        });
                }
                (
                    NamespaceTarget::Package(package),
                    NamespaceAction::Read(name) | NamespaceAction::Exists(name),
                ) => {
                    if package == self.root && changed_root_binding(&name) {
                        problem = Some("observes generated Root support bindings".into());
                    } else if matches!(&usage.operation, NamespaceUseKind::Read { .. })
                        || matches!(&usage.operation, NamespaceUseKind::Argument { .. })
                    {
                        let image = self.image(package)?;
                        if image.index.binding_names.contains(name.as_str()) {
                            self.require_binding_at(
                                observation.node,
                                Need::Binding {
                                    package,
                                    binding: name.into(),
                                },
                                EdgeKind::Lexical,
                                "namespace value exposes this binding".into(),
                                Some(usage.span.in_source(observation.source)),
                                ReferenceUse::Unrecorded,
                            );
                            added = true;
                        } else if self.use_active_binding(observation, package, &name) {
                            added = true;
                        }
                    }
                }
                (NamespaceTarget::Package(package), NamespaceAction::Names)
                    if self.packages.role(package) == PackageRole::Linked
                        && !self.image(package)?.index.lifecycle.on_load
                        && self.image(package)?.index.dynlibs.is_empty() => {}
                (_, NamespaceAction::Enumerate | NamespaceAction::Names) => {
                    problem =
                        Some("reads every binding of an incomplete namespace name universe".into());
                }
                (_, NamespaceAction::Escape) => {
                    problem =
                        Some("namespace value escapes without an established consumer".into());
                }
                (NamespaceTarget::Unproved, _) => {
                    problem = Some(UNESTABLISHED_TARGET.into());
                }
            }
            if let Some(problem) = problem {
                self.diagnostic(
                    observation.node,
                    observation.owner,
                    Some(&observation.binding),
                    RejectCode::UnsupportedRootTransformation,
                    problem,
                    Some(usage.span.in_source(observation.source)),
                );
            }
        }
        Ok(added)
    }
}

fn member_frame(frame: Option<ReturnedFrame>, member: &Atom) -> NamespaceTarget {
    match frame {
        Some(ReturnedFrame {
            functions: ReturnedFunctions::Members(members),
            writable,
        }) if members.contains(member) => NamespaceTarget::Frame(writable),
        _ => NamespaceTarget::Unproved,
    }
}
