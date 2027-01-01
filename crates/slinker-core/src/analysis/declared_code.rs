use super::arguments::matched_arg_index;
use super::s3::CallableId;
use super::state::{AnalyzerState, ParsedSite};
use crate::Result;
use crate::package::{PackageId, PackageProvider, PackageRole};
use crate::syntax::{
    CallSite, DeclaredDomain, OakParser, ParsedExpression, ParsedRFile, SourceKey, Sources,
    TextWithBraces, names_in_glue_text,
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
        for template in &expression.texts_with_braces {
            self.block_linked_packages_named_in(site, template)?;
        }
        for template in self.literal_glue_texts(site, expression)? {
            self.read_glue_text(site, template)?;
        }
        Ok(())
    }

    fn read_glue_text(&self, site: ParsedSite<'_>, template: &TextWithBraces) -> Result<()> {
        self.retain_quoted_names(site, &names_in_glue_text(template))
    }

    fn block_linked_packages_named_in(
        &self,
        site: ParsedSite<'_>,
        template: &TextWithBraces,
    ) -> Result<()> {
        if !template.text.as_str().contains("::") {
            return Ok(());
        }
        for quoted in names_in_glue_text(template) {
            let Some(name) = &quoted.package else {
                continue;
            };
            if let Some(package) = self.packages.resolve(name)?
                && self.packages.role(package) == PackageRole::Linked
            {
                self.retain_quoted_names(site, std::slice::from_ref(&quoted))?;
            }
        }
        Ok(())
    }

    fn literal_glue_texts<'a>(
        &self,
        site: ParsedSite<'_>,
        expression: &'a ParsedExpression,
    ) -> Result<Vec<&'a TextWithBraces>> {
        let mut found = Vec::new();
        if expression.texts_with_braces.is_empty() {
            return Ok(found);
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
            found.extend(texts.into_iter().filter(|text| {
                glue_arguments.iter().any(|index| {
                    call.arguments[*index]
                        .span
                        .is_some_and(|argument| argument.contains_range(text.span))
                })
            }));
        }
        Ok(found)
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
