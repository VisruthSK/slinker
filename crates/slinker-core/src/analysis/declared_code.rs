use super::arguments::matched_arg_index;
use super::parse_cache::ParseState;
use super::s3::CallableId;
use super::state::{AnalyzerState, CodeHolder, ParsedSite};
use crate::Result;
use crate::analysis::{NodeId, RejectCode};
use crate::package::{
    Atom, BindingName, EnvironmentLabel, PackageId, PackageImage, PackageProvider,
};
use crate::syntax::{
    CallSite, DeclaredDomain, ParsedExpression, ParsedRFile, SourceId, SourceKey, TextPiece,
    TextPlace, TextRange, TextSource, names_in_glue_text, text_pieces,
};
use std::collections::HashSet;
use std::sync::Arc;

pub(super) fn evaluates_declared_code(
    parsed: &ParsedRFile,
    expression: &ParsedExpression,
    call: &CallSite,
) -> bool {
    let formals = &["expr", "envir", "enclos"];
    let (Some(code), Some(environment)) = (
        matched_arg_index(call, formals, "expr"),
        matched_arg_index(call, formals, "envir").and_then(|index| call.arg_binding(index)),
    ) else {
        return false;
    };
    let code_binding = call.arg_binding(code).or_else(|| {
        let span = call.arguments.get(code)?.span?;
        let parse = expression
            .calls
            .iter()
            .find(|inner| inner.span == span && inner.callee == "parse")?;
        let text = matched_arg_index(
            parse,
            &[
                "file",
                "n",
                "text",
                "prompt",
                "keep.source",
                "srcfile",
                "encoding",
            ],
            "text",
        )?;
        parse.arg_binding(text)
    });
    code_binding.is_some_and(|code| parsed.is_evaluated_in(code, environment, call.scope))
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct GlueParameter {
    source: SourceId,
    name: Atom,
}

#[derive(Default)]
pub(super) struct GlueTexts {
    parameters: Vec<GlueParameter>,
    unfollowed: Vec<UnknownText>,
    read: HashSet<LiteralText>,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct LiteralText {
    source: SourceId,
    span: TextRange,
    text: Atom,
}

#[derive(Clone, Debug)]
struct UnknownText {
    source: SourceId,
    span: Option<TextRange>,
    origin: String,
}

struct CodePlace {
    package: PackageId,
    node: NodeId,
    key: SourceKey,
    image: Arc<PackageImage>,
    environment: EnvironmentLabel,
    code: Arc<str>,
}

impl CodePlace {
    fn binding(&self) -> Option<&BindingName> {
        self.key.namespace_binding()
    }
}

#[derive(Default)]
struct FoundTexts {
    literal: Vec<LiteralText>,
    unknown: Vec<UnknownText>,
}

impl<P: PackageProvider> AnalyzerState<P> {
    pub(super) fn record_glue_parameters(&self, site: ParsedSite<'_>, parsed: &ParsedRFile) {
        for declaration in &parsed.declarations {
            if !matches!(declaration.domain, DeclaredDomain::EvaluatedAsGlueIn(_)) {
                continue;
            }
            let name = &declaration.binding.name;
            let is_parameter = parsed.expressions.first().is_some_and(|expression| {
                expression.parameters.contains(name)
                    && expression
                        .frame
                        .as_ref()
                        .is_some_and(|frame| frame.scope == declaration.binding.defining_scope)
            });
            let mut texts = self.glue_texts.lock();
            if is_parameter {
                texts.parameters.push(GlueParameter {
                    source: site.source,
                    name: name.clone(),
                });
            } else {
                texts.unfollowed.push(UnknownText {
                    source: site.source,
                    span: Some(declaration.span),
                    origin: format!("`{name}`, which is not a parameter of this function"),
                });
            }
        }
    }

    pub(super) fn settle_glue_texts(&self) -> Result<bool> {
        let found = self.find_glue_texts()?;
        let mut is_new = false;
        for literal in found.literal {
            if self.glue_texts.lock().read.insert(literal.clone()) {
                is_new = true;
                self.read_glue_text(&literal)?;
            }
        }
        Ok(is_new)
    }

    pub(super) fn finalize_glue_texts(&self) -> Result<()> {
        for unknown in self.find_glue_texts()?.unknown {
            let Some(place) = self.code_place(unknown.source)? else {
                continue;
            };
            self.diagnostic(
                place.node,
                place.package,
                Some(&place.key.to_string()),
                RejectCode::SemanticAmbiguity,
                format!(
                    "code inside `{{}}` can come from {}, and slinker cannot tell which functions it uses",
                    unknown.origin
                ),
                unknown.span.map(|span| span.in_source(unknown.source)),
            );
        }
        Ok(())
    }

    fn read_glue_text(&self, literal: &LiteralText) -> Result<()> {
        let Some(place) = self.code_place(literal.source)? else {
            return Ok(());
        };
        let binding = place.key.to_string();
        let site = ParsedSite {
            source: literal.source,
            node: place.node,
            package: place.package,
            image: &place.image,
            binding: &binding,
            lexical_environment: &place.environment,
            holder: CodeHolder::Binding,
        };
        self.retain_quoted_names(
            site,
            &names_in_glue_text(literal.text.as_str(), literal.span),
        )
    }

    fn find_glue_texts(&self) -> Result<FoundTexts> {
        let (mut pending, unfollowed) = {
            let texts = self.glue_texts.lock();
            (texts.parameters.clone(), texts.unfollowed.clone())
        };
        let mut found = FoundTexts {
            literal: Vec::new(),
            unknown: unfollowed,
        };
        let mut seen = pending.iter().cloned().collect::<HashSet<_>>();
        while let Some(parameter) = pending.pop() {
            for (source, span, piece) in self.texts_given_to(&parameter, &mut found.unknown)? {
                match piece {
                    TextPiece::Literal(text) => found.literal.push(LiteralText {
                        source,
                        span: span.unwrap_or(TextRange::new(0, 0)),
                        text,
                    }),
                    TextPiece::Parameter(name) => {
                        let outer = GlueParameter { source, name };
                        if seen.insert(outer.clone()) {
                            pending.push(outer);
                        }
                    }
                    TextPiece::Unknown => found.unknown.push(UnknownText {
                        source,
                        span,
                        origin: "text slinker cannot read here".to_owned(),
                    }),
                }
            }
        }
        Ok(found)
    }

    fn texts_given_to(
        &self,
        parameter: &GlueParameter,
        unknown: &mut Vec<UnknownText>,
    ) -> Result<Vec<(SourceId, Option<TextRange>, TextPiece)>> {
        let GlueParameter { source, name } = parameter;
        let mut given = Vec::new();
        let Some(place) = self.code_place(*source)? else {
            return Ok(given);
        };
        given.extend(
            self.pieces_at(&place, TextPlace::DefaultOf(name.as_str()))?
                .into_iter()
                .map(|piece| (*source, None, piece)),
        );
        let hidden = |caller: &str| UnknownText {
            source: *source,
            span: None,
            origin: format!("`{name}`, which {caller}"),
        };
        let (Some(binding), Some(formals)) = (place.binding(), self.formals_of(&place)) else {
            unknown.push(hidden("is given by callers slinker cannot see"));
            return Ok(given);
        };
        let callable = CallableId {
            package: place.package,
            binding: binding.clone(),
        };
        if self.is_externally_callable(&callable)? {
            unknown.push(hidden("the package's user can give"));
            return Ok(given);
        }
        let mut arguments = Vec::new();
        {
            let invocations = self.invocations.lock();
            let coverage = invocations.coverage(&callable);
            if coverage.open() || coverage.pending() {
                unknown.push(hidden("is given by callers slinker cannot see"));
                return Ok(given);
            }
            for invocation in coverage.invocations() {
                match invocation.arguments_that_may_supply(&formals, name.as_str()) {
                    Some(supplied) => arguments.extend(
                        supplied
                            .into_iter()
                            .map(|argument| (invocation.source, invocation.call, argument.span)),
                    ),
                    None => arguments.push((invocation.source, invocation.call, None)),
                }
            }
        }
        for (source, call, argument) in arguments {
            let pieces = match (argument, self.code_place(source)?) {
                (Some(argument), Some(place)) => {
                    self.pieces_at(&place, TextPlace::Argument(argument))?
                }
                _ => vec![TextPiece::Unknown],
            };
            given.extend(
                pieces
                    .into_iter()
                    .map(|piece| (source, Some(argument.unwrap_or(call)), piece)),
            );
        }
        Ok(given)
    }

    fn pieces_at(&self, place: &CodePlace, text: TextPlace<'_>) -> Result<Vec<TextPiece>> {
        let context = self.oak_parse_context(place.package, &place.image, &place.environment)?;
        Ok(text_pieces(
            &TextSource {
                code: &place.code,
                context: &context,
            },
            text,
        ))
    }

    fn formals_of(&self, place: &CodePlace) -> Option<Vec<Atom>> {
        match self
            .parses
            .lock()
            .state(&(place.package, place.key.clone()))?
        {
            ParseState::Parsed(parsed) => Some(parsed.expressions.first()?.parameters.clone()),
            ParseState::Blocked => None,
        }
    }

    fn code_place(&self, source: SourceId) -> Result<Option<CodePlace>> {
        let (origin, code) = {
            let parses = self.parses.lock();
            let Some(entry) = parses.sources().get(&source) else {
                return Ok(None);
            };
            (entry.origin.clone(), Arc::clone(&entry.text))
        };
        let Some(package) = self.packages.resolve(&origin.package)? else {
            return Ok(None);
        };
        let image = self.image(package)?;
        let closure = match &origin.key {
            SourceKey::Binding(name) => image
                .binding(name)
                .and_then(|binding| binding.object.closure.as_ref()),
            SourceKey::Private {
                environment,
                binding,
            } => image
                .private_binding(environment, binding)
                .and_then(|binding| binding.object.closure.as_ref()),
            SourceKey::Closure { .. } => None,
        };
        let environment = match (&origin.key, closure) {
            (SourceKey::Closure { environment, .. }, _) => environment.clone(),
            (_, Some(closure)) => closure.environment.clone(),
            (_, None) => return Ok(None),
        };
        Ok(Some(CodePlace {
            package,
            node: self.source_node(package, &origin.key),
            key: origin.key,
            image,
            environment,
            code,
        }))
    }
}
