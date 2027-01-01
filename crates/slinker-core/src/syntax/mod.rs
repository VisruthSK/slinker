pub mod facts;
pub mod oak;
pub mod source;

pub(crate) use facts::QuotedName;
pub use facts::{
    ActiveBindingDef, BindingDeclaration, CallArgument, CallId, CallSite, CallableName,
    CalledFunction, CalleeKind, DeclaredDomain, EnvironmentOrigins, EvalPhase, FixedNames,
    FunctionFrame, FunctionOrigin, FunctionSource, LexicalBindingId, LexicalScopeId, MemberCall,
    NameRef, NameRefKind, NamespaceInfoRead, NamespaceInfoReceiver, NamespaceUse, NamespaceUseKind,
    OptionRead, OptionSetting, OptionUses, PackageGuard, PackageRef, ParsedExpression, ParsedRFile,
    PassedEnvironment, PinnedDefault, QualifiedCall, ReplacementValue, ResourceArguments,
    ResourcePackage, ResourceRef, ReturnedFrame, ReturnedFunctions, SemanticIssue,
    SemanticIssueKind, StaticArg, StaticEnvironment, SyntaxEffect, SyntaxEffectKind, ValuePart,
    WrittenName,
};
pub(crate) use oak::SharedNames;
pub(crate) use oak::{
    LiteralText, TextCode, TextEnvironment, TextPiece, TextPlace, TextSource, code_in_text,
    text_environment, text_pieces,
};
pub(crate) use oak::{NamespaceImportResolution, NamespaceImports};
pub use oak::{OakParseContext, OakParser};
pub use source::{SourceId, SourceKey, SourceLocation, SourceOrigin, Sources, Span, TextRange};
