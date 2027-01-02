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
    CallSite, DeclaredDomain, LiteralText, ParsedExpression, ParsedRFile, SourceId, SourceKey,
    TextCode, TextEnvironment, TextPiece, TextPlace, TextRange, TextSource, code_in_text,
    text_environment, text_pieces,
};
use std::collections::{HashMap, HashSet};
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
    environment: TextEnvironment,
}

struct GivenText {
    source: SourceId,
    given_to: TextRange,
    span: Option<TextRange>,
    piece: TextPiece,
    environment: TextEnvironment,
}

#[derive(Default)]
pub(super) struct GlueTexts {
    parameters: Vec<GlueParameter>,
    unfollowed: Vec<UnknownText>,
    read: HashMap<GlueText, Arc<TextCode>>,
    joined: HashSet<GlueText>,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct GlueText {
    source: SourceId,
    given_to: TextRange,
    span: TextRange,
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
    with_code: Vec<GlueText>,
    unknown: Vec<UnknownText>,
}

impl<P: PackageProvider> AnalyzerState<P> {
    pub(super) fn record_glue_parameters(&self, site: ParsedSite<'_>, parsed: &ParsedRFile) {
        for declaration in &parsed.declarations {
            let DeclaredDomain::EvaluatedAsGlueIn(environment) = &declaration.domain else {
                continue;
            };
            let name = &declaration.binding.name;
            let is_parameter = parsed.expressions.first().is_some_and(|expression| {
                expression.parameters.contains(name)
                    && expression
                        .frame
                        .as_ref()
                        .is_some_and(|frame| frame.scope == declaration.binding.defining_scope)
            });
            let is_unchanged = parsed.expressions.first().is_some_and(|expression| {
                expression
                    .unchanged_parameters
                    .iter()
                    .any(|parameter| parameter.name == environment.name)
            });
            let mut texts = self.glue_texts.lock();
            if is_parameter {
                texts.parameters.push(GlueParameter {
                    source: site.source,
                    name: name.clone(),
                    environment: if is_unchanged {
                        TextEnvironment::Parameter(environment.name.clone())
                    } else {
                        TextEnvironment::Unknown
                    },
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
        let mut is_new = false;
        for text in self.find_glue_texts()?.with_code {
            if self.glue_texts.lock().joined.insert(text.clone()) {
                is_new = true;
                self.join_glue_code(&text)?;
            }
        }
        Ok(is_new)
    }

    pub(super) fn finalize_glue_texts(&self) -> Result<()> {
        for unknown in self.find_glue_texts()?.unknown {
            self.block_glue_text(
                unknown.source,
                unknown.span,
                format!(
                    "code inside `{{}}` can come from {}, and slinker cannot tell which functions it uses",
                    unknown.origin
                ),
            )?;
        }
        let texts = self
            .glue_texts
            .lock()
            .joined
            .iter()
            .cloned()
            .collect::<Vec<_>>();
        for text in texts {
            let code = self.code_of(&text)?;
            let TextCode::Written { code, .. } = &*code else {
                continue;
            };
            let unwritable = self
                .relocations
                .lock()
                .take_within(&text.span.in_source(text.source));
            for relocation in unwritable {
                let place = relocation.source().range();
                let rewritten = code.get(place.start..place.end).unwrap_or_default();
                self.block_glue_text(
                    text.source,
                    Some(place),
                    format!(
                        "code inside `{{}}` uses `{rewritten}`, which only works once slinker rewrites it, and slinker cannot rewrite text"
                    ),
                )?;
            }
        }
        Ok(())
    }

    fn block_glue_text(
        &self,
        source: SourceId,
        span: Option<TextRange>,
        message: String,
    ) -> Result<()> {
        if let Some(place) = self.code_place(source)? {
            self.diagnostic(
                place.node,
                place.package,
                Some(&place.key.to_string()),
                RejectCode::SemanticAmbiguity,
                message,
                span.map(|span| span.in_source(source)),
            );
        }
        Ok(())
    }

    fn join_glue_code(&self, text: &GlueText) -> Result<()> {
        let code = self.code_of(text)?;
        let (TextCode::Written { facts, .. }, Some(place)) =
            (&*code, self.code_place(text.source)?)
        else {
            return Ok(());
        };
        if let SourceKey::Binding(binding) = &place.key {
            self.check_linked_onload_libname(place.node, place.package, binding, facts);
        }
        let binding = place.key.to_string();
        let site = ParsedSite {
            source: text.source,
            node: place.node,
            package: place.package,
            image: &place.image,
            binding: &binding,
            lexical_environment: &place.environment,
            holder: match place.key {
                SourceKey::Closure { .. } => CodeHolder::StoredValue,
                SourceKey::Binding(_) | SourceKey::Private { .. } => CodeHolder::Binding,
            },
        };
        self.process_facts(site, facts)
    }

    fn code_of(&self, text: &GlueText) -> Result<Arc<TextCode>> {
        if let Some(code) = self.glue_texts.lock().read.get(text) {
            return Ok(Arc::clone(code));
        }
        let code = match self.code_place(text.source)? {
            Some(place) => {
                let context =
                    self.oak_parse_context(place.package, &place.image, &place.environment)?;
                code_in_text(
                    text.source,
                    &TextSource {
                        code: &place.code,
                        context: &context,
                    },
                    &LiteralText {
                        span: text.span,
                        given_to: text.given_to,
                    },
                )
            }
            None => TextCode::Blocked("text slinker cannot read here"),
        };
        let code = Arc::new(code);
        self.glue_texts
            .lock()
            .read
            .insert(text.clone(), Arc::clone(&code));
        Ok(code)
    }

    fn find_glue_texts(&self) -> Result<FoundTexts> {
        let (mut pending, unfollowed) = {
            let texts = self.glue_texts.lock();
            (texts.parameters.clone(), texts.unfollowed.clone())
        };
        let mut found = FoundTexts {
            with_code: Vec::new(),
            unknown: unfollowed,
        };
        let mut seen = pending.iter().cloned().collect::<HashSet<_>>();
        while let Some(parameter) = pending.pop() {
            for given in self.texts_given_to(&parameter, &mut found.unknown)? {
                let GivenText {
                    source,
                    given_to,
                    span,
                    piece,
                    environment,
                } = given;
                match piece {
                    TextPiece::Literal(literal) => {
                        let text = GlueText {
                            source,
                            given_to,
                            span: literal,
                        };
                        let origin = match &*self.code_of(&text)? {
                            TextCode::Absent => continue,
                            TextCode::Blocked(origin) => origin,
                            TextCode::Written { .. }
                                if environment == TextEnvironment::OwnFrame =>
                            {
                                found.with_code.push(text);
                                continue;
                            }
                            TextCode::Written { .. } => {
                                "text that may be evaluated in another frame than the one it is written in"
                            }
                        };
                        found.unknown.push(UnknownText {
                            source,
                            span: Some(literal),
                            origin: origin.to_owned(),
                        });
                    }
                    TextPiece::Parameter(name) => {
                        let outer = GlueParameter {
                            source,
                            name,
                            environment: match environment {
                                TextEnvironment::OwnFrame => TextEnvironment::Unknown,
                                environment => environment,
                            },
                        };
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
    ) -> Result<Vec<GivenText>> {
        let GlueParameter {
            source,
            name,
            environment,
        } = parameter;
        let mut given = Vec::new();
        let Some(place) = self.code_place(*source)? else {
            return Ok(given);
        };
        given.extend(
            self.pieces_at(&place, TextPlace::DefaultOf(name.as_str()))?
                .into_iter()
                .map(|piece| GivenText {
                    source: *source,
                    given_to: TextRange::new(0, 0),
                    span: None,
                    piece,
                    environment: environment.clone(),
                }),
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
        let default_environment = match environment {
            TextEnvironment::Parameter(name) => {
                match self.environment_at(&place, TextPlace::DefaultOf(name.as_str()))? {
                    TextEnvironment::CallerFrame => TextEnvironment::OwnFrame,
                    _ => TextEnvironment::Unknown,
                }
            }
            TextEnvironment::CallerFrame => TextEnvironment::OwnFrame,
            TextEnvironment::OwnFrame | TextEnvironment::Unknown => TextEnvironment::Unknown,
        };
        let mut arguments = Vec::new();
        {
            let invocations = self.invocations.lock();
            let coverage = invocations.coverage(&callable);
            if coverage.open() || coverage.pending() {
                unknown.push(hidden("is given by callers slinker cannot see"));
                return Ok(given);
            }
            for invocation in coverage.invocations() {
                let given_environment = match environment {
                    TextEnvironment::Parameter(name) => {
                        match invocation.only_argument_supplying(&formals, name.as_str()) {
                            Some(Some(argument)) => {
                                argument.span.map_or(Err(TextEnvironment::Unknown), |span| {
                                    Ok(TextPlace::Argument(span))
                                })
                            }
                            Some(None) => Err(default_environment.clone()),
                            None => Err(TextEnvironment::Unknown),
                        }
                    }
                    _ => Err(default_environment.clone()),
                };
                match invocation.arguments_that_may_supply(&formals, name.as_str()) {
                    Some(supplied) => arguments.extend(supplied.into_iter().map(|argument| {
                        (
                            invocation.source,
                            invocation.call,
                            argument.span,
                            given_environment.clone(),
                        )
                    })),
                    None => arguments.push((
                        invocation.source,
                        invocation.call,
                        None,
                        given_environment,
                    )),
                }
            }
        }
        for (source, call, argument, environment) in arguments {
            let place = self.code_place(source)?;
            let environment = match (environment, &place) {
                (Ok(argument), Some(place)) => self.environment_at(place, argument)?,
                (Ok(_), None) => TextEnvironment::Unknown,
                (Err(known), _) => known,
            };
            let pieces = match (argument, place) {
                (Some(argument), Some(place)) => {
                    self.pieces_at(&place, TextPlace::Argument(argument))?
                }
                _ => vec![TextPiece::Unknown],
            };
            given.extend(pieces.into_iter().map(|piece| GivenText {
                source,
                given_to: call,
                span: Some(argument.unwrap_or(call)),
                piece,
                environment: environment.clone(),
            }));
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

    fn environment_at(
        &self,
        place: &CodePlace,
        environment: TextPlace<'_>,
    ) -> Result<TextEnvironment> {
        let context = self.oak_parse_context(place.package, &place.image, &place.environment)?;
        Ok(text_environment(
            &TextSource {
                code: &place.code,
                context: &context,
            },
            environment,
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
