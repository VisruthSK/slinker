pub mod code;
pub mod facts;
pub mod oak;
pub mod source;

pub use facts::{
    ActiveBindingDef, BindingDeclaration, CallArgument, CallId, CallSite, CallableName,
    CalledFunction, CalleeKind, DeclaredDomain, EvalPhase, FixedNames, FunctionFrame,
    FunctionOrigin, FunctionSource, IdempotentFunction, LexicalBindingId, LexicalScopeId, NameRef,
    NameRefKind, NamespaceInfoRead, NamespaceInfoReceiver, NamespaceUse, NamespaceUseKind,
    OptionRead, OptionSetting, OptionUses, PackageGuard, PackageRef, ParsedExpression, ParsedRFile,
    PinnedDefault, QualifiedCall, ReplacementValue, ResourceArguments, ResourcePackage,
    ResourceRef, ReturnedFrame, SemanticIssue, SemanticIssueKind, StaticArg, StaticEnvironment,
    SyntaxEffect, SyntaxEffectKind,
};
pub(crate) use oak::SharedNames;
pub(crate) use oak::{NamespaceImportResolution, NamespaceImports};
pub use oak::{OakParseContext, OakParser};
pub use source::{SourceId, SourceKey, SourceLocation, SourceOrigin, Sources, Span, TextRange};
