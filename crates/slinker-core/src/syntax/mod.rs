pub mod code;
pub mod facts;
pub mod oak;
pub mod source;

pub(crate) use facts::QuotedName;
pub use facts::{
    ActiveBindingDef, BindingDeclaration, CallArgument, CallId, CallSite, CallableName,
    CalledFunction, CalleeKind, DeclaredDomain, EnvironmentOrigins, EvalPhase, FixedNames,
    FunctionFrame, FunctionOrigin, FunctionSource, IdempotentFunction, LexicalBindingId,
    LexicalScopeId, NameRef, NameRefKind, NamespaceInfoRead, NamespaceInfoReceiver, NamespaceUse,
    NamespaceUseKind, OptionRead, OptionSetting, OptionUses, PackageGuard, PackageRef,
    ParsedExpression, ParsedRFile, PassedEnvironment, PinnedDefault, QualifiedCall,
    ReplacementValue, ResourceArguments, ResourcePackage, ResourceRef, ReturnedFrame,
    ReturnedFunctions, SemanticIssue, SemanticIssueKind, StaticArg, StaticEnvironment,
    SyntaxEffect, SyntaxEffectKind, ValuePart, WrittenName,
};
pub(crate) use oak::SharedNames;
pub(crate) use oak::{NamespaceImportResolution, NamespaceImports};
pub use oak::{OakParseContext, OakParser};
pub(crate) use oak::{
    TextEnvironment, TextPiece, TextPlace, TextSource, glue_code, local_names, text_environment,
    text_pieces,
};
pub use source::{SourceId, SourceKey, SourceLocation, SourceOrigin, Sources, Span, TextRange};
