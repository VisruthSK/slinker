use super::arguments::{MatchScope, match_arguments};
use super::reflection::ProcessObservation;
use super::s3::CallableId;
use super::state::{AnalyzerState, ParsedSite};
use crate::Result;
use crate::analysis::{Need, NodeId, RejectCode};
use crate::package::{Atom, PackageId, PackageProvider};
use crate::syntax::{CallArgument, EnvironmentOrigins, ParsedExpression, Span, StaticArg};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct EnvironmentModel {
    functions: Vec<FunctionEnvironments>,
}

struct FunctionEnvironments {
    node: NodeId,
    package: PackageId,
    binding: String,
    formals: Vec<String>,
    written: Vec<Write>,
    passed: Vec<Pass>,
    returned: Sources,
}

struct Write {
    operation: Atom,
    span: Span,
    sources: Sources,
}

struct Pass {
    callee: CallableId,
    names: Vec<Option<Atom>>,
    argument: usize,
    has_dots: bool,
    sources: Sources,
}

struct Sources {
    known: Reach,
    parameters: Vec<Atom>,
    results: Vec<CallableId>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Reach {
    is_frame: bool,
    is_global: bool,
}

impl Reach {
    fn or(self, other: Self) -> Self {
        Self {
            is_frame: self.is_frame || other.is_frame,
            is_global: self.is_global || other.is_global,
        }
    }

    fn is_empty(self) -> bool {
        self == Self::default()
    }
}

#[derive(Default)]
struct Reached {
    parameters: HashMap<(CallableId, String), Reach>,
    results: HashMap<CallableId, Reach>,
}

impl Reached {
    fn of(&self, callable: &CallableId, sources: &Sources) -> Reach {
        let parameters = sources.parameters.iter().filter_map(|parameter| {
            self.parameters
                .get(&(callable.clone(), parameter.as_str().to_owned()))
        });
        let results = sources
            .results
            .iter()
            .filter_map(|callee| self.results.get(callee));
        parameters
            .chain(results)
            .fold(sources.known, |reach, other| reach.or(*other))
    }
}

fn widen<K: Eq + std::hash::Hash>(reached: &mut HashMap<K, Reach>, key: K, reach: Reach) -> bool {
    if reach.is_empty() {
        return false;
    }
    let entry = reached.entry(key).or_default();
    let widened = entry.or(reach);
    let changed = *entry != widened;
    *entry = widened;
    changed
}

impl FunctionEnvironments {
    fn callable(&self) -> CallableId {
        CallableId {
            package: self.package,
            binding: self.binding.as_str().into(),
        }
    }
}

impl Pass {
    fn received_by<'a>(&self, formals: &'a [String]) -> Vec<&'a String> {
        if self.has_dots {
            return formals.iter().collect();
        }
        match match_arguments(
            self.names.iter().map(|name| name.as_deref()),
            formals,
            MatchScope::Signature,
        ) {
            Ok(matched) => {
                let received = (0..formals.len())
                    .find(|formal| matched.argument(*formal) == Some(self.argument))
                    .map(|formal| &formals[formal])
                    .or_else(|| formals.iter().find(|formal| *formal == "..."));
                received.into_iter().collect()
            }
            Err(_) => formals.iter().collect(),
        }
    }
}

impl EnvironmentModel {
    fn reached(&self) -> Reached {
        let mut reached = Reached::default();
        let by_callable =
            self.functions
                .iter()
                .fold(HashMap::<_, Vec<_>>::new(), |mut functions, function| {
                    functions
                        .entry(function.callable())
                        .or_default()
                        .push(function);
                    functions
                });
        loop {
            let mut changed = false;
            for function in &self.functions {
                let callable = function.callable();
                let returned = reached.of(&callable, &function.returned);
                changed |= widen(&mut reached.results, callable.clone(), returned);
                for pass in &function.passed {
                    let reach = reached.of(&callable, &pass.sources);
                    if reach.is_empty() {
                        continue;
                    }
                    for callee in by_callable.get(&pass.callee).into_iter().flatten() {
                        for formal in pass.received_by(&callee.formals) {
                            changed |= widen(
                                &mut reached.parameters,
                                (pass.callee.clone(), formal.clone()),
                                reach,
                            );
                        }
                    }
                }
            }
            if !changed {
                return reached;
            }
        }
    }
}

fn is_dots(argument: &CallArgument) -> bool {
    argument.name.is_none()
        && matches!(&argument.value, Some(StaticArg::Symbol(symbol)) if symbol == "...")
}

impl<P: PackageProvider> AnalyzerState<P> {
    pub(super) fn observe_environments(
        &self,
        site: ParsedSite<'_>,
        expression: &ParsedExpression,
    ) -> Result<()> {
        let flows = &expression.environments;
        let mut written = Vec::new();
        for write in &flows.written {
            if let Some(call) = expression.calls.spanning(write.span)
                && !self.guards_active(site, &call.guards, &call.span.in_source(site.source))?
            {
                continue;
            }
            written.push(Write {
                operation: write.operation.clone(),
                span: write.span.in_source(site.source),
                sources: self.environment_sources(site, expression, &write.origins)?,
            });
        }
        let mut passed = Vec::new();
        for pass in &flows.passed {
            let Some(call) = expression.calls.iter().find(|call| call.id() == pass.call) else {
                continue;
            };
            if !self.guards_active(site, &call.guards, &call.span.in_source(site.source))? {
                continue;
            }
            let Some(callee) = self.call_target(
                site.source,
                site.package,
                site.image,
                site.lexical_environment,
                call,
            )?
            else {
                continue;
            };
            let mut sources = self.environment_sources(site, expression, &pass.origins)?;
            sources.known.is_frame |= pass.origins.is_own;
            passed.push(Pass {
                callee,
                names: call
                    .arguments
                    .iter()
                    .map(|argument| argument.name.clone())
                    .collect(),
                argument: pass.argument,
                has_dots: call.arguments.iter().any(is_dots),
                sources,
            });
        }
        let is_binding = self.need_node(&Need::Binding {
            package: site.package,
            binding: site.binding.into(),
        }) == site.node;
        let returned = if is_binding {
            self.environment_sources(site, expression, &flows.returned)?
        } else {
            self.environment_sources(site, expression, &EnvironmentOrigins::default())?
        };
        if written.is_empty() && passed.is_empty() && returned.is_empty() {
            return Ok(());
        }
        self.environments
            .lock()
            .functions
            .push(FunctionEnvironments {
                node: site.node,
                package: site.package,
                binding: site.binding.into(),
                formals: expression
                    .parameters
                    .iter()
                    .map(|parameter| parameter.as_str().to_owned())
                    .collect(),
                written,
                passed,
                returned,
            });
        Ok(())
    }

    fn environment_sources(
        &self,
        site: ParsedSite<'_>,
        expression: &ParsedExpression,
        origins: &EnvironmentOrigins,
    ) -> Result<Sources> {
        let mut results = Vec::new();
        for producer in &origins.calls {
            if let Some(call) = expression.calls.iter().find(|call| call.id() == *producer)
                && let Some(callee) = self.call_target(
                    site.source,
                    site.package,
                    site.image,
                    site.lexical_environment,
                    call,
                )?
            {
                results.push(callee);
            }
        }
        Ok(Sources {
            known: Reach {
                is_frame: origins.is_caller,
                is_global: origins.is_global,
            },
            parameters: origins.parameters.clone(),
            results,
        })
    }

    pub(super) fn settle_environment_writes(&self) {
        let model = std::mem::take(&mut *self.environments.lock());
        let reached = model.reached();
        for function in &model.functions {
            let callable = function.callable();
            for write in &function.written {
                let reach = reached.of(&callable, &write.sources);
                if reach.is_frame && !write.sources.known.is_frame {
                    self.diagnostic(
                        function.node,
                        function.package,
                        Some(&function.binding),
                        RejectCode::SemanticAmbiguity,
                        format!("`{}` changes its caller's variables", write.operation),
                        Some(write.span.clone()),
                    );
                }
                if reach.is_global {
                    self.reflection
                        .lock()
                        .process_observations
                        .push(ProcessObservation {
                            node: function.node,
                            package: function.package,
                            binding: function.binding.clone(),
                            operation: write.operation.as_str().into(),
                            span: write.span.clone(),
                        });
                }
            }
        }
    }
}

impl Sources {
    fn is_empty(&self) -> bool {
        self.known.is_empty() && self.parameters.is_empty() && self.results.is_empty()
    }
}
