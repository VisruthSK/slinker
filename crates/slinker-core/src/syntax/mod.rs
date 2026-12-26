pub mod facts;
pub mod oak;
pub mod source;

pub use facts::{
    ActiveBindingDef, BindingDeclaration, CallArgument, CallId, CallSite, CallableName,
    CalledFunction, CalleeKind, CallerFrames, DeclaredDomain, EnvironmentOrigins, EvalPhase,
    FixedNames, FunctionFrame, FunctionOrigin, FunctionSource, LexicalBindingId, LexicalScopeId,
    MemberCall, NameRef, NameRefKind, NamespaceInfoRead, NamespaceInfoReceiver, NamespaceUse,
    NamespaceUseKind, OptionRead, OptionSetting, OptionUses, PackageGuard, PackageRef,
    ParsedExpression, ParsedRFile, PassedEnvironment, PinnedDefault, QualifiedCall,
    ReplacementValue, ResourceArguments, ResourcePackage, ResourceRef, ReturnedFrame,
    ReturnedFunctions, SemanticIssue, SemanticIssueKind, StaticArg, StaticEnvironment,
    SyntaxEffect, SyntaxEffectKind, ValuePart,
};
pub(crate) use oak::FrameAccess;
pub(crate) use oak::SharedNames;
pub(crate) use oak::{NamespaceImportResolution, NamespaceImports};
pub use oak::{OakParseContext, OakParser};
pub use source::{SourceId, SourceKey, SourceLocation, SourceOrigin, Sources, Span, TextRange};
