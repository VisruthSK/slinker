use super::BuildContextError;
use super::emit::{RExpr, namespace_expression, namespace_get, native_library, r_string};
use crate::ir::{BindingLookup, CodeId, ProgramIr, RelocationTarget};
use crate::package::{CanonicalSyntax, SyntaxValidation};
use crate::syntax::TextRange;
use crate::worker::protocol::{AppendedArgumentSpec, RelocationSiteSpec};
use crate::worker::service::PreparationWorker;
use std::collections::BTreeMap;

#[derive(Debug)]
pub(super) struct RelocatedCode {
    sources: BTreeMap<CodeId, String>,
}

impl RelocatedCode {
    pub(super) fn verify(
        program: &ProgramIr,
        worker: &mut PreparationWorker,
    ) -> Result<Self, BuildContextError> {
        let mut planned = BTreeMap::<CodeId, Vec<(TextRange, Replacement)>>::new();
        for relocation in program.relocations() {
            let code = program.code(relocation.site.code);
            planned.entry(relocation.site.code).or_default().push((
                code.occurrence(relocation.site.occurrence),
                Replacement::planned(program, &relocation.target),
            ));
        }
        let mut sources = BTreeMap::new();
        for (id, code) in program.indexed_codes() {
            let original = code.source();
            let source = match planned.remove(&id) {
                None => {
                    let CanonicalSyntax::Stable(shape) = worker.canonical_syntax(original)? else {
                        return Err(BuildContextError::InvalidCode(format!(
                            "CodeIr {id:?} is not stable across target-R parse/deparse"
                        )));
                    };
                    if &shape != code.normalized_shape() {
                        return Err(BuildContextError::InvalidCode(format!(
                            "CodeIr {id:?} changed normalized shape before emission: expected {}, got {}",
                            code.normalized_shape(),
                            shape
                        )));
                    }
                    original.to_owned()
                }
                Some(mut sites) => {
                    sites.sort_by_key(|(range, _)| range.start);
                    let rewritten = splice(original, &sites);
                    let specs = sites
                        .into_iter()
                        .map(|(range, replacement)| replacement.site(range))
                        .collect();
                    if let SyntaxValidation::Rejected(message) =
                        worker.verify_relocation(original, &rewritten, specs)?
                    {
                        return Err(BuildContextError::InvalidCode(format!(
                            "CodeIr {id:?} does not match its planned relocations: {message}"
                        )));
                    }
                    rewritten
                }
            };
            sources.insert(id, source);
        }
        Ok(Self { sources })
    }

    pub(super) fn source(&self, code: CodeId) -> &str {
        &self.sources[&code]
    }
}

struct Replacement {
    expression: RExpr,
    appended_argument: Option<AppendedArgument>,
}

struct AppendedArgument {
    name: &'static str,
    value: RExpr,
}

impl Replacement {
    fn expression(expression: RExpr) -> Self {
        Self {
            expression,
            appended_argument: None,
        }
    }

    fn planned(program: &ProgramIr, target: &RelocationTarget) -> Self {
        match target {
            RelocationTarget::Binding { target, lookup } => Self::expression(match lookup {
                BindingLookup::Exported { name } => RExpr::new(format!(
                    "base::getExportedValue({}, {})",
                    namespace_expression(
                        program,
                        program
                            .namespace(program.binding_namespace(*target))
                            .package
                    ),
                    r_string(name),
                )),
                BindingLookup::Internal => namespace_get(program, *target),
            }),
            RelocationTarget::RequireNamespace { loaded } => {
                Self::expression(loaded.map_or_else(
                    || RExpr::from("base::invisible(FALSE)"),
                    |package| {
                        RExpr::new(format!(
                            "base::invisible(base::tryCatch({{ {}; TRUE }}, error = function(e) FALSE))",
                            namespace_expression(program, package)
                        ))
                    },
                ))
            }
            RelocationTarget::Namespace { package, .. }
            | RelocationTarget::NamespaceArgument { package } => {
                Self::expression(namespace_expression(program, *package))
            }
            RelocationTarget::LoadedQuery | RelocationTarget::InstalledQuery { check: false } => {
                Self::expression(RExpr::from("TRUE"))
            }
            RelocationTarget::InstalledQuery { check: true } => {
                Self::expression(RExpr::from("base::invisible(NULL)"))
            }
            RelocationTarget::NativeSymbol {
                package,
                component,
                symbol,
                interface,
            } => Self::expression(RExpr::new(format!(
                "base::getDLLRegisteredRoutines({})[[{}]][[{}]]",
                native_library(program, *package, component),
                r_string(interface.registration_table()),
                r_string(symbol)
            ))),
            RelocationTarget::NativeLibrary { package, component } => {
                Self::expression(native_library(program, *package, component))
            }
            RelocationTarget::DescriptionArgument { description } => {
                let package = program.package(program.resource(*description).package);
                Self {
                    expression: r_string(&package.identity().name),
                    appended_argument: Some(AppendedArgument {
                        name: "lib.loc",
                        value: RExpr::new(format!(
                            "base::system.file(\"slinker\", \"resources\", package = {})",
                            r_string(&program.package(program.root_package()).identity().name)
                        )),
                    }),
                }
            }
            RelocationTarget::Dataset { package, dataset } => {
                Self::expression(RExpr::new(format!(
                    "base::getExportedValue({}, {})",
                    namespace_expression(program, *package),
                    r_string(dataset)
                )))
            }
            RelocationTarget::DataArgument { package } => Self {
                expression: r_string(&program.package(*package).identity().name),
                appended_argument: Some(AppendedArgument {
                    name: "lib.loc",
                    value: RExpr::new(format!(
                        "base::system.file(\"slinker\", \"datalib\", package = {})",
                        r_string(&program.package(program.root_package()).identity().name)
                    )),
                }),
            },
            RelocationTarget::PackageVersion { version } => Self::expression(RExpr::new(format!(
                "base::package_version({})",
                r_string(version.as_ref())
            ))),
            RelocationTarget::AbsentResource => Self::expression(r_string("")),
            RelocationTarget::DroppedOption => {
                Self::expression(RExpr::from("base::invisible(NULL)"))
            }
            RelocationTarget::RenamedOption => Self::expression(RExpr::new(format!(
                "(function(...) {{ settings <- base::list(...); base::names(settings) <- base::paste0({}, base::names(settings)); base::options(settings) }})",
                r_string(&private_option_prefix(program))
            ))),
            RelocationTarget::OptionLookup { names } => {
                let names = names
                    .iter()
                    .map(|name| r_string(name).to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                Self::expression(RExpr::new(format!(
                    "(function(x, default = NULL) {{ value <- base::getOption(x); if (base::is.null(value) && base::is.character(x) && base::length(x) == 1L && x %in% base::c({names})) value <- base::getOption(base::paste0({}, x)); if (base::is.null(value)) default else value }})",
                    r_string(&private_option_prefix(program))
                )))
            }
            RelocationTarget::Resource { target } => {
                let resource = program.resource(*target);
                let package = program.package(resource.package).identity();
                Self::expression(RExpr::new(format!(
                    "base::system.file(\"slinker\", \"resources\", {}, {}, package = {})",
                    r_string(&package.name),
                    r_string(&resource.path),
                    r_string(&program.package(program.root_package()).identity().name)
                )))
            }
        }
    }

    fn text(&self) -> String {
        match &self.appended_argument {
            None => self.expression.to_string(),
            Some(argument) => format!(
                "{}, {} = {}",
                self.expression, argument.name, argument.value
            ),
        }
    }

    fn site(self, range: TextRange) -> RelocationSiteSpec {
        RelocationSiteSpec {
            start: range.start,
            end: range.end,
            replacement: self.expression.into_source(),
            appended_argument: self.appended_argument.map(|argument| AppendedArgumentSpec {
                name: argument.name.into(),
                value: argument.value.into_source(),
            }),
        }
    }
}

fn splice(original: &str, sites: &[(TextRange, Replacement)]) -> String {
    let mut source = original.to_owned();
    for (range, replacement) in sites.iter().rev() {
        source.replace_range(range.start..range.end, &replacement.text());
    }
    source
}

fn private_option_prefix(program: &ProgramIr) -> String {
    let root = program.package(program.root_package()).identity();
    format!("slinker.{}.", root.name)
}
