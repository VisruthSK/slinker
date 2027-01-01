use crate::package::{Atom, BindingName, PackageName};
use crate::syntax::source::{SourceId, TextRange};

use std::collections::BTreeSet;

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameRefKind {
    External,
    ConditionalFallthrough,
    MaybeLocal,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct NameRef {
    pub name: BindingName,
    pub kind: NameRefKind,
    pub phase: EvalPhase,
    pub guards: Vec<PackageGuard>,
    pub span: TextRange,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct QuotedName {
    pub package: Option<PackageName>,
    pub name: BindingName,
    pub span: TextRange,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct TextWithBraces {
    pub text: Atom,
    pub span: TextRange,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvalPhase {
    Materialization,
    Runtime,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum PackageGuard {
    Available(PackageName),
    Loaded(PackageName),
    Selected(PackageName),
}

impl PackageGuard {
    pub fn package(&self) -> &PackageName {
        match self {
            Self::Available(package) | Self::Loaded(package) | Self::Selected(package) => package,
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct PackageRef {
    pub package: PackageName,
    pub symbol: BindingName,
    pub internal: bool,
    pub guards: Vec<PackageGuard>,
    pub argument_of: Vec<TextRange>,
    pub is_in_formula: bool,
    pub span: TextRange,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CalleeKind {
    DefinitelyLexical,
    DefinitelyExternal,
    ConditionalFallthrough,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq, Hash)]
pub enum QualifiedCall {
    Exported(Atom),
    Internal(Atom),
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq, Hash)]
pub struct CallId {
    pub span: TextRange,
    pub callee: Atom,
    pub qualification: Option<QualifiedCall>,
}

impl QualifiedCall {
    pub fn package(&self) -> &str {
        match self {
            Self::Exported(package) | Self::Internal(package) => package,
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct CallSite {
    pub callee: Atom,
    pub callee_kind: CalleeKind,
    pub callee_functions: Option<Box<[CalledFunction]>>,
    pub qualification: Option<QualifiedCall>,
    pub arguments: Box<[CallArgument]>,
    pub scope: LexicalScopeId,
    pub phase: EvalPhase,
    pub guards: Vec<PackageGuard>,
    pub span: TextRange,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum FixedNames {
    AllExcept(BTreeSet<Atom>),
    Unknown,
}

impl FixedNames {
    pub fn contains(&self, name: &str) -> bool {
        match self {
            Self::AllExcept(rebound) => !rebound.contains(name),
            Self::Unknown => false,
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum FunctionOrigin {
    Literal,
    Named(CallableName),
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum CalledFunction {
    Written(FunctionOrigin),
    Returned(TextRange),
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct CallArgument {
    pub value: Option<StaticArg>,
    pub name: Option<Atom>,
    pub span: Option<TextRange>,
    pub functions: Option<Box<[FunctionOrigin]>>,
    pub is_function_literal: bool,
    pub is_checked_function: bool,
    pub binding: Option<LexicalBindingId>,
}

impl CallSite {
    pub fn id(&self) -> CallId {
        CallId {
            span: self.span,
            callee: self.callee.clone(),
            qualification: self.qualification.clone(),
        }
    }
    pub fn qualified_package(&self) -> Option<&str> {
        self.qualification.as_ref().map(QualifiedCall::package)
    }
    pub fn passes_dots(&self) -> bool {
        self.arguments.iter().any(
            |argument| matches!(&argument.value, Some(StaticArg::Symbol(name)) if name == "..."),
        )
    }

    pub fn arg_count(&self) -> usize {
        self.arguments.len()
    }

    pub fn static_arg(&self, index: usize) -> Option<&StaticArg> {
        self.arguments.get(index)?.value.as_ref()
    }

    pub fn arg_name(&self, index: usize) -> Option<&str> {
        self.arguments.get(index)?.name.as_deref()
    }

    pub fn arg_span(&self, index: usize) -> Option<&TextRange> {
        self.arguments.get(index)?.span.as_ref()
    }

    pub fn arg_binding(&self, index: usize) -> Option<&LexicalBindingId> {
        self.arguments.get(index)?.binding.as_ref()
    }

    pub fn arg_functions(&self, index: usize) -> Option<&[FunctionOrigin]> {
        self.arguments.get(index)?.functions.as_deref()
    }

    pub fn arg_is_local_closure(&self, index: usize) -> bool {
        self.arg_functions(index).is_some_and(|functions| {
            functions
                .iter()
                .all(|function| matches!(function, FunctionOrigin::Literal))
        })
    }
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct ResourceRef {
    pub package: ResourcePackage,
    pub arguments: ResourceArguments,
    pub guards: Vec<PackageGuard>,
    pub scope: LexicalScopeId,
    pub span: TextRange,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum ResourceArguments {
    Static { path: String, must_work: bool },
    Unsupported,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum ResourcePackage {
    Literal(String),
    Computed(Option<LexicalBindingId>),
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum StaticArg {
    Logical(bool),
    String(Atom),
    Symbol(Atom),
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum StaticEnvironment {
    Unproved,
    Enclosure(Box<[FunctionSource]>),
    TopLevel,
    Namespace(PackageName),
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct ReplacementValue {
    pub target: TextRange,
    pub span: TextRange,
    pub value: Option<StaticArg>,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct OptionRead {
    pub span: TextRange,
    pub uses: OptionUses,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum OptionUses {
    Unknown,
    Known {
        generics: BTreeSet<Atom>,
        held_in_variable: bool,
    },
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum FunctionSource {
    Named(CallableName),
    Returned(CallId),
    Member(CallId, Atom),
    OwnMember(Atom),
    TopLevel,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum ReturnedFunctions {
    Closure,
    Members(BTreeSet<Atom>),
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct ReturnedFrame {
    pub functions: ReturnedFunctions,
    pub writable: Vec<Atom>,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct OptionSetting {
    pub name: Atom,
    pub callee: TextRange,
    pub statement: TextRange,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct ActiveBindingDef {
    pub name: Atom,
    pub target: StaticEnvironment,
    pub certain: bool,
    pub guards: Vec<PackageGuard>,
    pub span: TextRange,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyntaxEffectKind {
    SuperAssignment,
    IndirectPackageWrite,
    UnsupportedAssignmentTarget,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct SyntaxEffect {
    pub kind: SyntaxEffectKind,
    pub target: Option<Atom>,
    pub target_enclosing_local: bool,
    pub value_symbol: Option<Atom>,
    pub value_may_be_text: bool,
    pub phase: EvalPhase,
    pub guards: Vec<PackageGuard>,
    pub span: TextRange,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum SemanticIssueKind {
    UnsupportedControl,
    AmbiguousEffect,
    AmbiguousAttachOrder,
    UninstalledPackage,
    SourceCycle,
    InvalidDeclaration,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct SemanticIssue {
    pub kind: SemanticIssueKind,
    pub message: String,
    pub span: Option<TextRange>,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone)]
pub struct Calls(Vec<CallSite>);

impl Calls {
    pub(super) fn new(mut calls: Vec<CallSite>) -> Self {
        fn key(call: &CallSite) -> (usize, usize, Option<&str>, &str) {
            (
                call.span.start,
                call.span.end,
                call.qualified_package(),
                call.callee.as_str(),
            )
        }
        calls.sort_by(|left, right| key(left).cmp(&key(right)));
        calls.dedup_by(|left, right| {
            left.span.start == right.span.start
                && left.span.end == right.span.end
                && left.callee == right.callee
                && left.qualification == right.qualification
        });
        Self(calls)
    }

    pub fn starting_at(&self, offset: usize) -> impl Iterator<Item = &CallSite> {
        let first = self.0.partition_point(|call| call.span.start < offset);
        self.0[first..]
            .iter()
            .take_while(move |call| call.span.start == offset)
    }

    pub fn spanning(&self, range: TextRange) -> Option<&CallSite> {
        self.starting_at(range.start)
            .find(|call| call.span.end == range.end)
    }

    pub(super) fn guards_mut(
        &mut self,
    ) -> impl Iterator<Item = (&TextRange, &mut Vec<PackageGuard>)> {
        self.0.iter_mut().map(|call| (&call.span, &mut call.guards))
    }

    pub(super) fn arguments_mut(&mut self) -> impl Iterator<Item = &mut CallArgument> {
        self.0.iter_mut().flat_map(|call| &mut call.arguments)
    }

    pub(super) fn unresolved_symbols_mut(&mut self) -> impl Iterator<Item = &mut CallArgument> {
        self.0
            .iter_mut()
            .flat_map(|call| &mut call.arguments)
            .filter(|argument| {
                argument.functions.is_none() && matches!(argument.value, Some(StaticArg::Symbol(_)))
            })
    }
}

impl std::ops::Deref for Calls {
    type Target = [CallSite];

    fn deref(&self) -> &[CallSite] {
        &self.0
    }
}

impl<'a> IntoIterator for &'a Calls {
    type Item = &'a CallSite;
    type IntoIter = std::slice::Iter<'a, CallSite>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone)]
pub struct ParsedExpression {
    pub span: TextRange,
    pub assigned_value_start: Option<usize>,
    pub frame: Option<FunctionFrame>,
    pub parameters: Vec<Atom>,
    pub used_parameters: Vec<Atom>,
    pub pinned_defaults: Vec<PinnedDefault>,
    pub unchanged_parameters: Vec<UnchangedParameter>,
    pub fixed_names: FixedNames,
    pub references: Vec<NameRef>,
    pub quoted_names: Vec<QuotedName>,
    pub texts_with_braces: Vec<TextWithBraces>,
    pub quoted_local_calls: Vec<TextRange>,
    pub package_refs: Vec<PackageRef>,
    pub resource_refs: Vec<ResourceRef>,
    pub calls: Calls,
    pub active_bindings: Vec<ActiveBindingDef>,
    pub option_settings: Vec<OptionSetting>,
    pub option_reads: Vec<OptionRead>,
    pub replacement_values: Vec<ReplacementValue>,
    pub slot_writes: Vec<TextRange>,
    pub effects: Vec<SyntaxEffect>,
    pub namespace_info_reads: Vec<NamespaceInfoRead>,
    pub namespace_uses: Vec<NamespaceUse>,
    pub library_searches_after_unloaded: Vec<TextRange>,
    pub returned_calls: Vec<TextRange>,
    pub returned_frame: Option<ReturnedFrame>,
    pub environments: EnvironmentFlows,
    pub member_calls: Vec<MemberCall>,
}

impl ParsedExpression {
    pub(crate) fn split_off(&mut self, range: TextRange) -> Self {
        fn split<T>(facts: &mut Vec<T>, inside: impl Fn(&T) -> bool) -> Vec<T> {
            let (taken, left) = std::mem::take(facts).into_iter().partition(inside);
            *facts = left;
            taken
        }
        let within = |span: TextRange| range.contains_range(span);
        Self {
            references: split(&mut self.references, |fact| within(fact.span)),
            quoted_names: split(&mut self.quoted_names, |fact| within(fact.span)),
            texts_with_braces: split(&mut self.texts_with_braces, |fact| within(fact.span)),
            quoted_local_calls: split(&mut self.quoted_local_calls, |fact| within(*fact)),
            package_refs: split(&mut self.package_refs, |fact| within(fact.span)),
            resource_refs: split(&mut self.resource_refs, |fact| within(fact.span)),
            calls: Calls(split(&mut self.calls.0, |fact| within(fact.span))),
            active_bindings: split(&mut self.active_bindings, |fact| within(fact.span)),
            option_settings: split(&mut self.option_settings, |fact| within(fact.statement)),
            option_reads: split(&mut self.option_reads, |fact| within(fact.span)),
            replacement_values: split(&mut self.replacement_values, |fact| within(fact.target)),
            slot_writes: split(&mut self.slot_writes, |fact| within(*fact)),
            returned_calls: split(&mut self.returned_calls, |fact| within(*fact)),
            library_searches_after_unloaded: split(
                &mut self.library_searches_after_unloaded,
                |fact| within(*fact),
            ),
            effects: split(&mut self.effects, |fact| within(fact.span)),
            namespace_info_reads: split(&mut self.namespace_info_reads, |fact| within(fact.span)),
            namespace_uses: split(&mut self.namespace_uses, |fact| within(fact.span)),
            member_calls: split(&mut self.member_calls, |fact| within(fact.receiver)),
            pinned_defaults: self.pinned_defaults.clone(),
            unchanged_parameters: self.unchanged_parameters.clone(),
            parameters: self.parameters.clone(),
            used_parameters: self.used_parameters.clone(),
            fixed_names: self.fixed_names.clone(),
            returned_frame: self.returned_frame.clone(),
            environments: EnvironmentFlows {
                written: split(&mut self.environments.written, |fact| within(fact.span)),
                passed: split(&mut self.environments.passed, |fact| within(fact.call.span)),
                defaults: self.environments.defaults.clone(),
                returned: self.environments.returned.clone(),
                returned_members: self.environments.returned_members.clone(),
            },
            ..*self
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Default)]
pub struct EnvironmentFlows {
    pub written: Vec<WrittenEnvironment>,
    pub passed: Vec<PassedEnvironment>,
    pub defaults: Vec<DefaultEnvironment>,
    pub returned: EnvironmentOrigins,
    pub returned_members: EnvironmentOrigins,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone)]
pub enum WrittenName {
    Constant(Atom),
    Parameter(Atom),
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone)]
pub struct WrittenEnvironment {
    pub operation: Atom,
    pub names: Vec<WrittenName>,
    pub span: TextRange,
    pub origins: EnvironmentOrigins,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone)]
pub struct DefaultEnvironment {
    pub parameter: Atom,
    pub part: ValuePart,
    pub origins: EnvironmentOrigins,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone)]
pub struct PassedEnvironment {
    pub call: CallId,
    pub argument: usize,
    pub part: ValuePart,
    pub origins: EnvironmentOrigins,
}

#[derive(
    serde::Serialize, serde::Deserialize, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash,
)]
pub enum ValuePart {
    Whole,
    Member,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Default)]
pub struct EnvironmentOrigins {
    pub is_caller: bool,
    pub is_own: bool,
    pub is_global: bool,
    pub parameters: Vec<(Atom, ValuePart)>,
    pub calls: Vec<(CallId, ValuePart)>,
}

impl EnvironmentOrigins {
    pub fn extend(&mut self, other: Self) {
        self.is_caller |= other.is_caller;
        self.is_own |= other.is_own;
        self.is_global |= other.is_global;
        for (parameter, part) in other.parameters {
            self.add_parameter(parameter, part);
        }
        for call in other.calls {
            if !self.calls.contains(&call) {
                self.calls.push(call);
            }
        }
    }

    pub fn add_parameter(&mut self, parameter: Atom, part: ValuePart) {
        let parameter = (parameter, part);
        if !self.parameters.contains(&parameter) {
            self.parameters.push(parameter);
        }
    }

    pub fn is_empty(&self) -> bool {
        !self.is_caller && !self.is_own && self.is_unchecked()
    }

    pub fn is_unchecked(&self) -> bool {
        !self.is_global && self.parameters.is_empty() && self.calls.is_empty()
    }
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub struct FunctionFrame {
    pub scope: LexicalScopeId,
    pub defines_names: bool,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct UnchangedParameter {
    pub name: Atom,
    pub counted_default: Option<u16>,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct PinnedDefault {
    pub name: Atom,
    pub value: Atom,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct NamespaceInfoRead {
    pub receiver: NamespaceInfoReceiver,
    pub field: Option<String>,
    pub span: TextRange,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct MemberCall {
    pub receiver: TextRange,
    pub member: Atom,
    pub accessor: CallId,
    pub defines_accessor_method: bool,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct NamespaceUse {
    pub target: StaticEnvironment,
    pub producer: CallId,
    pub operation: NamespaceUseKind,
    pub span: TextRange,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum NamespaceUseKind {
    Read {
        binding: BindingName,
        accessor: CallId,
    },
    Write(BindingName),
    Metadata,
    Alias,
    Argument {
        call: CallId,
        index: usize,
        peer: Option<CallId>,
    },
    Escape,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum NamespaceInfoReceiver {
    Lexical,
    Namespace(PackageName),
    Computed,
}

#[derive(Debug, Clone)]
pub struct ParsedRFile {
    pub source: SourceId,
    pub facts: ParsedFacts,
}

impl std::ops::Deref for ParsedRFile {
    type Target = ParsedFacts;
    fn deref(&self) -> &ParsedFacts {
        &self.facts
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ParsedFacts {
    pub expressions: Vec<ParsedExpression>,
    pub issues: Vec<SemanticIssue>,
    pub scope_parents: Vec<Option<LexicalScopeId>>,
    pub declarations: Vec<BindingDeclaration>,
    pub error_message_code: Vec<TextRange>,
}

#[derive(
    serde::Serialize,
    serde::Deserialize,
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
)]
pub struct LexicalScopeId(pub u32);

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq, Hash)]
pub struct LexicalBindingId {
    pub defining_scope: LexicalScopeId,
    pub name: Atom,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct BindingDeclaration {
    pub declaring_scope: LexicalScopeId,
    pub binding: LexicalBindingId,
    pub domain: DeclaredDomain,
    pub span: TextRange,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum DeclaredDomain {
    Classes(Vec<Vec<String>>),
    Strings(BTreeSet<String>),
    Callables(BTreeSet<CallableName>),
    MemberNames(LexicalBindingId),
    ErrorMessagesOnly,
    EvaluatedIn(LexicalBindingId),
    EvaluatedAsGlueIn(LexicalBindingId),
}

#[derive(
    serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash,
)]
pub struct CallableName {
    pub package: Option<PackageName>,
    pub name: BindingName,
}

impl ParsedRFile {
    pub fn only_describes_errors(&self, span: TextRange) -> bool {
        self.error_message_code
            .iter()
            .any(|code| code.contains_range(span))
    }

    pub fn scope_is_within(&self, scope: LexicalScopeId, ancestor: LexicalScopeId) -> bool {
        let mut current = Some(scope);
        while let Some(candidate) = current {
            if candidate == ancestor {
                return true;
            }
            current = self
                .scope_parents
                .get(candidate.0 as usize)
                .copied()
                .flatten();
        }
        false
    }

    fn visible_domains<'a>(
        &'a self,
        binding: &'a LexicalBindingId,
        use_scope: LexicalScopeId,
    ) -> impl Iterator<Item = &'a DeclaredDomain> {
        self.declarations
            .iter()
            .filter(move |declaration| {
                &declaration.binding == binding
                    && self.scope_is_within(use_scope, declaration.declaring_scope)
            })
            .map(|declaration| &declaration.domain)
    }

    pub fn is_evaluated_in(
        &self,
        code: &LexicalBindingId,
        environment: &LexicalBindingId,
        use_scope: LexicalScopeId,
    ) -> bool {
        self.visible_domains(code, use_scope).any(
            |domain| matches!(domain, DeclaredDomain::EvaluatedIn(declared) if declared == environment),
        )
    }

    pub fn class_domain_for(
        &self,
        binding: &LexicalBindingId,
        use_scope: LexicalScopeId,
    ) -> Option<Vec<Vec<String>>> {
        self.visible_domains(binding, use_scope)
            .filter_map(|domain| match domain {
                DeclaredDomain::Classes(classes) => Some(classes.clone()),
                DeclaredDomain::Strings(_)
                | DeclaredDomain::Callables(_)
                | DeclaredDomain::MemberNames(_)
                | DeclaredDomain::ErrorMessagesOnly
                | DeclaredDomain::EvaluatedIn(_)
                | DeclaredDomain::EvaluatedAsGlueIn(_) => None,
            })
            .reduce(|domain, classes| {
                domain
                    .into_iter()
                    .filter(|class| classes.contains(class))
                    .collect()
            })
    }

    pub fn string_domain_for(
        &self,
        binding: &LexicalBindingId,
        use_scope: LexicalScopeId,
    ) -> Option<BTreeSet<String>> {
        self.visible_domains(binding, use_scope)
            .filter_map(|domain| match domain {
                DeclaredDomain::Strings(strings) => Some(strings.clone()),
                DeclaredDomain::Classes(_)
                | DeclaredDomain::Callables(_)
                | DeclaredDomain::MemberNames(_)
                | DeclaredDomain::ErrorMessagesOnly
                | DeclaredDomain::EvaluatedIn(_)
                | DeclaredDomain::EvaluatedAsGlueIn(_) => None,
            })
            .reduce(|domain, strings| domain.intersection(&strings).cloned().collect())
    }

    pub fn callable_domain_for(
        &self,
        binding: &LexicalBindingId,
        use_scope: LexicalScopeId,
    ) -> Option<BTreeSet<CallableName>> {
        self.visible_domains(binding, use_scope)
            .filter_map(|domain| match domain {
                DeclaredDomain::Callables(callables) => Some(callables.clone()),
                DeclaredDomain::Classes(_)
                | DeclaredDomain::Strings(_)
                | DeclaredDomain::MemberNames(_)
                | DeclaredDomain::ErrorMessagesOnly
                | DeclaredDomain::EvaluatedIn(_)
                | DeclaredDomain::EvaluatedAsGlueIn(_) => None,
            })
            .reduce(|domain, callables| domain.intersection(&callables).cloned().collect())
    }
}
