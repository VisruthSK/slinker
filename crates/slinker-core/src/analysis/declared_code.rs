use super::arguments::matched_arg_index;
use super::s3::CallableId;
use super::state::{AnalyzerState, ParsedSite};
use crate::Result;
use crate::package::{PackageId, PackageProvider};
use crate::syntax::{
    CallSite, DeclaredDomain, OakParser, ParsedExpression, ParsedRFile, SourceKey, Sources,
    names_in_glue_text,
};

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

impl<P: PackageProvider> AnalyzerState<P> {
    pub(super) fn process_glue_texts(
        &self,
        site: ParsedSite<'_>,
        expression: &ParsedExpression,
    ) -> Result<()> {
        if expression.texts_with_braces.is_empty() {
            return Ok(());
        }
        for call in &expression.calls {
            let texts = expression
                .texts_with_braces
                .iter()
                .filter(|text| call.span.contains_range(text.span))
                .collect::<Vec<_>>();
            if texts.is_empty() {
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
            let glue_arguments = self.glue_arguments(&callee, call)?;
            let names = texts
                .into_iter()
                .filter(|text| {
                    glue_arguments.iter().any(|index| {
                        call.arguments[*index]
                            .span
                            .is_some_and(|argument| argument.contains_range(text.span))
                    })
                })
                .flat_map(names_in_glue_text)
                .collect::<Vec<_>>();
            self.retain_quoted_names(site, &names)?;
        }
        Ok(())
    }

    fn glue_arguments(&self, callee: &CallableId, call: &CallSite) -> Result<Vec<usize>> {
        let Some(parsed) = self.declarations_of(callee.package, callee)? else {
            return Ok(Vec::new());
        };
        let formals = parsed
            .expressions
            .first()
            .map(|expression| expression.parameters.as_slice())
            .unwrap_or_default();
        let matched = formals
            .iter()
            .filter(|formal| formal.as_str() != "...")
            .filter_map(|formal| Some((formal, matched_arg_index(call, formals, formal.as_str())?)))
            .collect::<Vec<_>>();
        let is_glue = |formal: &str| {
            parsed.declarations.iter().any(|declaration| {
                declaration.binding.defining_scope == declaration.declaring_scope
                    && declaration.binding.name.as_str() == formal
                    && matches!(declaration.domain, DeclaredDomain::EvaluatedAsGlueIn(_))
            })
        };
        Ok((0..call.arguments.len())
            .filter(|index| {
                is_glue(
                    matched
                        .iter()
                        .find(|(_, argument)| argument == index)
                        .map_or("...", |(formal, _)| formal.as_str()),
                )
            })
            .collect())
    }

    fn declarations_of(
        &self,
        package: PackageId,
        callee: &CallableId,
    ) -> Result<Option<ParsedRFile>> {
        let image = self.packages.binding_image(package, &callee.binding)?;
        let Some(closure) = image
            .binding(&callee.binding)
            .and_then(|binding| binding.object.closure.as_ref())
        else {
            return Ok(None);
        };
        if !closure.source.contains("evaluated_as_glue_in") {
            return Ok(None);
        }
        let source = Sources::default().add(
            self.packages.name(package),
            SourceKey::Binding(callee.binding.clone()),
            closure.source.clone(),
        );
        Ok(OakParser.parse_binding(source, &closure.source).ok())
    }
}
