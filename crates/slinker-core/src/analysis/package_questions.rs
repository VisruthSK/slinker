use super::arguments::matched_static_arg;
use super::reflection::ProcessObservation;
use super::relocation::PendingRelocation;
use super::s3::CallableId;
use super::state::{AnalyzerState, ParsedSite, SettledProgram};
use crate::Result;
use crate::analysis::{NodeId, RejectCode};
use crate::ir::PackageQuestion;
use crate::metadata::required_runtime_relations;
use crate::package::{ImportSpec, PackageId, PackageName, PackageProvider, PackageRole};
use crate::syntax::{
    CallArgument, CallId, CallSite, NamespaceUseKind, ParsedExpression, ParsedRFile, SourceId,
    Span, StaticArg, TextRange,
};
use std::collections::{BTreeSet, HashSet};

#[derive(Default)]
pub(super) struct PackageQuestions {
    asked: Vec<AskedWhileRunning>,
    pub(super) answered_namespaces: HashSet<(SourceId, CallId)>,
}

struct AskedWhileRunning {
    question: PackageQuestion,
    node: NodeId,
    package: PackageId,
    binding: String,
    call: CallSite,
    source: SourceId,
    callee: Span,
    compared_by_callers_of: Option<CallableId>,
}

fn asks_about_one_package(question: PackageQuestion, call: &CallSite) -> bool {
    let (formal, options): (_, &[&str]) = match question {
        PackageQuestion::CanBeLoaded => ("package", &["quietly"]),
        PackageQuestion::IsLoaded => ("name", &[]),
        PackageQuestion::Version => ("pkg", &[]),
        PackageQuestion::Namespace => ("ns", &[]),
        PackageQuestion::Folder => ("ns", &["which"]),
    };
    let is_dots = |argument: &CallArgument| matches!(&argument.value, Some(StaticArg::Symbol(name)) if name == "...");
    let Some((asked, rest)) = call.arguments.split_first() else {
        return false;
    };
    !is_dots(asked)
        && asked.name.as_deref().is_none_or(|name| name == formal)
        && rest.iter().all(|argument| {
            !is_dots(argument)
                && match argument.name.as_deref() {
                    Some(name) => options.contains(&name),
                    None => question == PackageQuestion::Folder,
                }
        })
}

pub(super) fn is_compared_with_empty_text(expression: &ParsedExpression, value: TextRange) -> bool {
    expression.calls.iter().any(|comparison| {
        let [left, right] = &*comparison.arguments else {
            return false;
        };
        let is_empty = |argument: &CallArgument| {
            matches!(&argument.value, Some(StaticArg::String(text)) if text.is_empty())
        };
        matches!(comparison.callee.as_str(), "==" | "!=")
            && (left.span == Some(value) && is_empty(right)
                || right.span == Some(value) && is_empty(left))
    })
}

impl<P: PackageProvider> AnalyzerState<P> {
    pub(super) fn asked_while_running(
        &self,
        site: ParsedSite<'_>,
        call: &CallSite,
        question: PackageQuestion,
    ) -> bool {
        self.ask(site, call, question, None)
    }

    fn ask(
        &self,
        site: ParsedSite<'_>,
        call: &CallSite,
        question: PackageQuestion,
        compared_by_callers_of: Option<CallableId>,
    ) -> bool {
        if !asks_about_one_package(question, call) {
            return false;
        }
        let Some(callee) = self.written_callee(site.source, call) else {
            return false;
        };
        self.questions.lock().asked.push(AskedWhileRunning {
            question,
            node: site.node,
            package: site.package,
            binding: site.binding.to_owned(),
            call: call.clone(),
            source: site.source,
            callee,
            compared_by_callers_of,
        });
        true
    }

    pub(super) fn written_callee(&self, source: SourceId, call: &CallSite) -> Option<Span> {
        let parses = self.parses.lock();
        let written = parses.sources().get(&source)?.text.get(call.span.start..)?;
        let bare = call.callee.as_str();
        let name = match call.qualified_package() {
            Some(package) => format!("{package}::{bare}"),
            None => bare.to_owned(),
        };
        written.starts_with(&format!("{name}(")).then(|| {
            TextRange::new(call.span.start, call.span.start + name.len()).in_source(source)
        })
    }

    pub(super) fn namespace_asked_while_running(
        &self,
        site: ParsedSite<'_>,
        parsed: &ParsedRFile,
        call: &CallSite,
    ) -> Result<bool> {
        let mut folders = Vec::new();
        let mut is_used = false;
        for expression in &parsed.expressions {
            for usage in &expression.namespace_uses {
                if usage.producer != call.id() {
                    continue;
                }
                is_used = true;
                let NamespaceUseKind::Argument {
                    call: consumer,
                    index: 0,
                    ..
                } = &usage.operation
                else {
                    return Ok(false);
                };
                let Some(consumer) = expression
                    .calls
                    .iter()
                    .find(|candidate| candidate.id() == *consumer)
                else {
                    return Ok(false);
                };
                if !self.call_resolves_definitely_to_base(
                    site.source,
                    site.package,
                    site.image,
                    site.lexical_environment,
                    consumer,
                )? {
                    return Ok(false);
                }
                match consumer.callee.as_str() {
                    "environmentIsLocked" | "isNamespace" => {}
                    ".getNamespaceInfo" => {
                        let reads_folder = matches!(
                            matched_static_arg(consumer, &["ns", "which"], "which"),
                            Some(StaticArg::String(field)) if field == "path"
                        );
                        let is_returned = expression.returned_calls.contains(&consumer.span);
                        let compared = is_compared_with_empty_text(expression, consumer.span);
                        if !reads_folder || !(is_returned || compared) {
                            return Ok(false);
                        }
                        folders.push((
                            consumer,
                            (!compared).then(|| CallableId {
                                package: site.package,
                                binding: site.binding.into(),
                            }),
                        ));
                    }
                    _ => return Ok(false),
                }
            }
        }
        if !is_used || !self.ask(site, call, PackageQuestion::Namespace, None) {
            return Ok(false);
        }
        for (folder, callers) in folders {
            if !self.ask(site, folder, PackageQuestion::Folder, callers) {
                return Ok(false);
            }
        }
        self.questions
            .lock()
            .answered_namespaces
            .insert((site.source, call.id()));
        Ok(true)
    }

    pub(super) fn settle_package_questions(&self, program: &SettledProgram) -> Result<()> {
        let asked = std::mem::take(&mut self.questions.lock().asked);
        if asked.is_empty() {
            return Ok(());
        }
        let linked = program.linked_packages().collect::<BTreeSet<_>>();
        let loaded = self.loaded_with_the_root()?;
        let left_out = self.required_package_left_out(&linked)?;
        let may_be_unloaded = linked
            .iter()
            .find(|package| !loaded.contains(package))
            .map(|package| self.packages.name(*package));
        for asked in asked {
            let problem = match (
                &asked.question,
                &may_be_unloaded,
                &asked.compared_by_callers_of,
            ) {
                _ if left_out.is_some() => left_out.as_ref().map(|package| {
                    format!(
                        "{}() on a package named while running can name `{package}`, which the original always has installed and the generated package does not keep",
                        asked.call.callee
                    )
                }),
                (PackageQuestion::IsLoaded, Some(package), _) => Some(format!(
                    "isNamespaceLoaded() on a package named while running can name Linked `{package}`, which the original loads only when it is first used"
                )),
                (PackageQuestion::Folder, _, Some(callable))
                    if !self
                        .invocations
                        .lock()
                        .every_caller_compares_with_empty_text(callable) =>
                {
                    Some(format!(
                        "{}() reads the installed path of a package named while running, and a Linked package has none",
                        asked.call.callee
                    ))
                }
                _ => None,
            };
            let span = asked.call.span.in_source(asked.source);
            if let Some(problem) = problem {
                self.diagnostic(
                    asked.node,
                    asked.package,
                    Some(&asked.binding),
                    RejectCode::DynamicPackageDiscovery,
                    problem,
                    Some(span),
                );
                continue;
            }
            if linked.is_empty() {
                continue;
            }
            if asked.question != PackageQuestion::Version {
                self.reflection
                    .lock()
                    .process_observations
                    .push(ProcessObservation {
                        node: asked.node,
                        package: asked.package,
                        binding: asked.binding.clone(),
                        operation: asked.call.callee.as_str().into(),
                        span,
                    });
            }
            self.relocations
                .lock()
                .push(PendingRelocation::AskedWhileRunning {
                    source: asked.callee,
                    question: asked.question,
                    linked: linked.clone(),
                });
        }
        Ok(())
    }

    fn required_package_left_out(
        &self,
        linked: &BTreeSet<PackageId>,
    ) -> Result<Option<PackageName>> {
        let kept = self
            .external
            .lock()
            .iter()
            .copied()
            .chain(linked.iter().copied())
            .collect::<HashSet<_>>();
        let mut seen = HashSet::from([self.root]);
        let mut pending = vec![self.root];
        while let Some(package) = pending.pop() {
            let image = self.image(package)?;
            let required = required_runtime_relations(&image.index.description)
                .map_err(crate::Error::Analysis)?;
            for relation in required {
                let name = relation.package();
                match self.packages.resolve(name)? {
                    None if name == "R" => {}
                    Some(required) if self.packages.is_platform(required) => {}
                    Some(required) if kept.contains(&required) => {
                        if linked.contains(&required) && seen.insert(required) {
                            pending.push(required);
                        }
                    }
                    _ => return Ok(Some(PackageName::from(name))),
                }
            }
        }
        Ok(None)
    }

    fn loaded_with_the_root(&self) -> Result<HashSet<PackageId>> {
        let mut loaded = HashSet::from([self.root]);
        let mut pending = vec![self.root];
        while let Some(package) = pending.pop() {
            for import in &self.image(package)?.index.imports {
                let (ImportSpec::All { package, .. } | ImportSpec::From { package, .. }) = import;
                if let Some(package) = self.packages.resolve(package)?
                    && self.packages.role(package) == PackageRole::Linked
                    && loaded.insert(package)
                {
                    pending.push(package);
                }
            }
        }
        Ok(loaded)
    }

    pub(super) fn dynamic_question(
        &self,
        site: ParsedSite<'_>,
        call: &CallSite,
        question: PackageQuestion,
    ) {
        if !self.asked_while_running(site, call, question) {
            self.dynamic_package_name(site.caller(), call);
        }
    }
}
