use super::arguments::matched_arg_index;
use super::invocation::{InvocationModel, OwnFormal};
use super::relocation::PendingRelocation;
use super::state::{AnalyzerState, CodeHolder, ParsedSite};
use crate::Result;
use crate::analysis::{Need, NodeId, RejectCode};
use crate::package::{
    BindingName, EnvironmentLabel, PackageId, PackageName, PackageProvider, PackageRole,
};
use crate::syntax::{
    CallSite, OptionSetting, ParsedExpression, ParsedRFile, Span, StaticArg, TextRange,
};
use std::collections::BTreeSet;
use std::str::FromStr;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PrivateOption {
    package: PackageName,
    name: BindingName,
}

impl FromStr for PrivateOption {
    type Err = &'static str;

    fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
        match value.split_once("::") {
            Some((package, name))
                if !package.is_empty()
                    && !name.is_empty()
                    && !package.contains(['/', '\\', ':'])
                    && !name.starts_with(':') =>
            {
                Ok(Self {
                    package: package.into(),
                    name: name.into(),
                })
            }
            _ => Err("expected PKG::OPTION"),
        }
    }
}

#[derive(Clone, Debug)]
enum OptionQuery {
    Exact(String),
    Prefix(String),
    PassedTo(OwnFormal),
    Any,
}

impl OptionQuery {
    fn may_name(&self, option: &str, invocations: &InvocationModel) -> bool {
        match self {
            Self::Exact(name) => name == option,
            Self::Prefix(prefix) => option.starts_with(prefix.as_str()),
            Self::PassedTo(formal) => invocations.may_pass_text(formal, |name| name == option),
            Self::Any => true,
        }
    }
}

struct OptionRead {
    node: NodeId,
    package: PackageId,
    binding: Option<String>,
    query: OptionQuery,
    lookup: Option<Span>,
    span: Span,
}

struct HeldSetting {
    node: NodeId,
    package: PackageId,
    binding: String,
    environment: EnvironmentLabel,
    parsed: ParsedRFile,
    setting: OptionSetting,
}

impl HeldSetting {
    fn statement(&self) -> Span {
        self.setting.statement.in_source(self.parsed.source)
    }
}

#[derive(Default)]
pub(super) struct OptionModel {
    held: Vec<HeldSetting>,
    kept: Vec<HeldSetting>,
    reads: Vec<OptionRead>,
}

impl<P: PackageProvider> AnalyzerState<P> {
    pub(super) fn hold_private_options(
        &self,
        site: ParsedSite<'_>,
        parsed: &ParsedRFile,
    ) -> Option<ParsedRFile> {
        if site.binding != ".onLoad" || self.packages.role(site.package) != PackageRole::Linked {
            return None;
        }
        let package = self.packages.name(site.package);
        let settings = parsed
            .expressions
            .iter()
            .flat_map(|expression| &expression.option_settings)
            .filter(|setting| {
                self.private_options.contains(&PrivateOption {
                    package: package.clone(),
                    name: setting.name.as_str().into(),
                })
            })
            .cloned()
            .collect::<Vec<_>>();
        if settings.is_empty() {
            return None;
        }
        let mut remaining = parsed.clone();
        let mut options = self.options.lock();
        for setting in settings {
            let mut held = parsed.clone();
            held.facts.issues.clear();
            held.facts.expressions = remaining
                .facts
                .expressions
                .iter_mut()
                .map(|expression| expression.split_off(setting.statement))
                .collect();
            options.held.push(HeldSetting {
                node: site.node,
                package: site.package,
                binding: site.binding.to_owned(),
                environment: site.lexical_environment.clone(),
                parsed: held,
                setting,
            });
        }
        Some(remaining)
    }

    pub(super) fn settle_private_options(&self) -> Result<bool> {
        let external = self.has_external_package();
        let kept = {
            let mut guard = self.options.lock();
            let invocations = self.invocations.lock();
            let OptionModel { held, reads, .. } = &mut *guard;
            let (kept, waiting) = std::mem::take(held)
                .into_iter()
                .partition::<Vec<_>, _>(|held| {
                    external
                        || reads
                            .iter()
                            .any(|read| read.query.may_name(&held.setting.name, &invocations))
                });
            *held = waiting;
            kept
        };
        if kept.is_empty() {
            return Ok(false);
        }
        for setting in kept {
            let image = self.image(setting.package)?;
            self.process_facts(
                ParsedSite {
                    source: setting.parsed.source,
                    node: setting.node,
                    package: setting.package,
                    image: &image,
                    binding: &setting.binding,
                    lexical_environment: &setting.environment,
                    holder: CodeHolder::Binding,
                },
                &setting.parsed,
            )?;
            self.options.lock().kept.push(setting);
        }
        Ok(true)
    }

    pub(super) fn finalize_private_options(&self) {
        let OptionModel { held, kept, reads } = std::mem::take(&mut *self.options.lock());
        self.diagnose_unused_private_options(held.iter().chain(&kept));
        self.reflection
            .lock()
            .process_observations
            .retain(|observation| {
                !kept
                    .iter()
                    .any(|kept| kept.statement().contains(&observation.span))
            });
        for dropped in &held {
            self.relocations
                .lock()
                .push(PendingRelocation::DroppedOption {
                    source: dropped.statement(),
                });
        }
        if kept.is_empty() || self.has_external_package() {
            return;
        }
        let names = kept
            .iter()
            .map(|kept| BindingName::from(kept.setting.name.as_str()))
            .collect::<BTreeSet<_>>();
        for kept in &kept {
            self.relocations
                .lock()
                .push(PendingRelocation::RenamedOption {
                    source: kept.setting.callee.in_source(kept.parsed.source),
                });
        }
        let readers = {
            let invocations = self.invocations.lock();
            reads
                .iter()
                .filter(|read| {
                    names
                        .iter()
                        .any(|name| read.query.may_name(name, &invocations))
                })
                .collect::<Vec<_>>()
        };
        for read in readers {
            match &read.lookup {
                Some(source) => self
                    .relocations
                    .lock()
                    .push(PendingRelocation::OptionLookup {
                        source: source.clone(),
                        names: names.clone(),
                    }),
                None => self.diagnostic(
                    read.node,
                    read.package,
                    read.binding.as_deref(),
                    RejectCode::DynamicLookup,
                    "session options are read in a form that cannot see a private option",
                    Some(read.span.clone()),
                ),
            }
        }
    }

    pub(super) fn option_call(
        &self,
        site: ParsedSite<'_>,
        expression: &ParsedExpression,
        call: &CallSite,
    ) -> Result<()> {
        if self.private_options.is_empty() {
            return Ok(());
        }
        let span = call.span.in_source(site.source);
        if call.callee == "getOption" {
            let query = self.option_query(site, expression, call)?;
            let lookup = self.lookup_name(site, call);
            self.record_option_read(
                site.node,
                site.package,
                Some(site.binding),
                query,
                lookup,
                span,
            );
            return Ok(());
        }
        if call.callee != "options" || self.discards_value(site, expression, call)? {
            return Ok(());
        }
        let queries = if call.arguments.is_empty() {
            vec![OptionQuery::Any]
        } else {
            call.arguments
                .iter()
                .filter(|argument| argument.name.is_none())
                .map(|argument| match &argument.value {
                    Some(StaticArg::String(name)) => OptionQuery::Exact(name.to_string()),
                    _ => OptionQuery::Any,
                })
                .collect()
        };
        for query in queries {
            self.record_option_read(
                site.node,
                site.package,
                Some(site.binding),
                query,
                None,
                span.clone(),
            );
        }
        Ok(())
    }

    pub(super) fn option_value(
        &self,
        node: NodeId,
        package: PackageId,
        binding: Option<&str>,
        name: &str,
        span: &Span,
    ) {
        if !self.private_options.is_empty() && matches!(name, "getOption" | "options" | ".Options")
        {
            self.record_option_read(node, package, binding, OptionQuery::Any, None, span.clone());
        }
    }

    fn record_option_read(
        &self,
        node: NodeId,
        package: PackageId,
        binding: Option<&str>,
        query: OptionQuery,
        lookup: Option<Span>,
        span: Span,
    ) {
        self.options.lock().reads.push(OptionRead {
            node,
            package,
            binding: binding.map(str::to_owned),
            query,
            lookup,
            span,
        });
    }

    fn option_query(
        &self,
        site: ParsedSite<'_>,
        expression: &ParsedExpression,
        call: &CallSite,
    ) -> Result<OptionQuery> {
        let Some(argument) = matched_arg_index(call, &["x", "default"], "x")
            .and_then(|index| call.arguments.get(index))
        else {
            return Ok(OptionQuery::Any);
        };
        if let Some(StaticArg::String(name)) = &argument.value {
            return Ok(OptionQuery::Exact(name.to_string()));
        }
        if let Some(StaticArg::Symbol(name)) = &argument.value
            && let Some(formal) = self.own_formal(site, expression, name)
        {
            return Ok(OptionQuery::PassedTo(formal));
        }
        let Some(paste) = argument
            .span
            .and_then(|span| expression.calls.spanning(span))
            .filter(|paste| paste.callee == "paste0")
        else {
            return Ok(OptionQuery::Any);
        };
        let prefix = paste
            .arguments
            .first()
            .and_then(|first| match (&first.name, &first.value) {
                (None, Some(StaticArg::String(prefix))) => Some(prefix.to_string()),
                _ => None,
            });
        let is_base = self.call_resolves_definitely_to_base(
            site.source,
            site.package,
            site.image,
            site.lexical_environment,
            paste,
        )?;
        Ok(match prefix {
            Some(prefix) if is_base => OptionQuery::Prefix(prefix),
            _ => OptionQuery::Any,
        })
    }

    fn discards_value(
        &self,
        site: ParsedSite<'_>,
        expression: &ParsedExpression,
        call: &CallSite,
    ) -> Result<bool> {
        for exit in &expression.calls {
            if exit.callee == "on.exit"
                && exit
                    .arguments
                    .first()
                    .is_some_and(|argument| argument.span == Some(call.span))
            {
                return self.call_resolves_definitely_to_base(
                    site.source,
                    site.package,
                    site.image,
                    site.lexical_environment,
                    exit,
                );
            }
        }
        Ok(false)
    }

    fn lookup_name(&self, site: ParsedSite<'_>, call: &CallSite) -> Option<Span> {
        let parses = self.parses.lock();
        let text = &parses.sources().get(&site.source)?.text;
        let written = text.get(call.span.start..)?;
        ["getOption", "base::getOption"]
            .into_iter()
            .find(|name| written.starts_with(&format!("{name}(")))
            .map(|name| {
                TextRange::new(call.span.start, call.span.start + name.len()).in_source(site.source)
            })
    }

    fn has_external_package(&self) -> bool {
        self.external
            .lock()
            .iter()
            .any(|package| !self.packages.is_platform(*package))
    }

    fn diagnose_unused_private_options<'a>(&self, used: impl Iterator<Item = &'a HeldSetting>) {
        let used = used
            .map(|held| PrivateOption {
                package: self.packages.name(held.package),
                name: held.setting.name.as_str().into(),
            })
            .collect::<BTreeSet<_>>();
        let node = self.need_node(&Need::Activation { package: self.root });
        for option in self.private_options.difference(&used) {
            self.diagnostic(
                node,
                self.root,
                None,
                RejectCode::InvalidDeclaration,
                format!(
                    "--private-option {}::{} matches no statement in a Linked .onLoad that only sets that option",
                    option.package, option.name
                ),
                None,
            );
        }
    }
}
