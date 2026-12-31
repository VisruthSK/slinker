use super::call::ResolvedCallee;
use super::caller_frames::{Found, Function};
use super::resolution::{BindingTarget, Resolution};
use super::state::{AnalyzerState, ParsedSite};
use crate::Result;
use crate::package::{DispatchCallee, EnvironmentLabel, PackageId, PackageImage, PackageProvider};
use crate::syntax::{CallSite, PackageRef, ParsedExpression};
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum AccessText {
    Kept,
    Rewritten,
}

impl<P: PackageProvider> AnalyzerState<P> {
    pub(super) fn access_text(
        &self,
        site: ParsedSite<'_>,
        expression: &ParsedExpression,
        reference: &PackageRef,
    ) -> Result<AccessText> {
        if self.is_root(site.package)
            || !self.reaches_a_linked_namespace(site.image, site.lexical_environment)?
            || self.may_name_itself_in_a_captured_call(site.package, reference)?
        {
            return Ok(AccessText::Rewritten);
        }
        for receiver in &reference.argument_of {
            let evaluates_in_caller = match expression.calls.spanning(*receiver) {
                Some(call) => {
                    self.evaluates_arguments_in_caller(site, call, reference.is_in_formula)?
                }
                None => false,
            };
            if !evaluates_in_caller {
                return Ok(AccessText::Rewritten);
            }
        }
        Ok(AccessText::Kept)
    }

    fn may_name_itself_in_a_captured_call(
        &self,
        caller: PackageId,
        reference: &PackageRef,
    ) -> Result<bool> {
        let is_linked = self
            .program_package(caller, &reference.package)?
            .is_some_and(|package| self.is_linked_code(package));
        if !is_linked {
            return Ok(false);
        }
        let found = if reference.internal {
            self.internal_function(&reference.package, &reference.symbol)?
        } else {
            self.exported_function(&reference.package, &reference.symbol)?
        };
        match found {
            Some(Found::Function(function)) => self.may_capture_its_call(&function),
            Some(Found::Base) | None => Ok(false),
        }
    }

    fn reaches_a_linked_namespace(
        &self,
        image: &PackageImage,
        environment: &EnvironmentLabel,
    ) -> Result<bool> {
        let mut environment = environment;
        let mut passed = HashSet::new();
        while let Some(private) = image.private_environment(environment) {
            if !passed.insert(environment) {
                return Ok(false);
            }
            environment = &private.parent;
        }
        let EnvironmentLabel::Namespace(package) = environment else {
            return Ok(false);
        };
        Ok(self
            .packages
            .resolve(package)?
            .is_some_and(|package| self.is_linked_code(package)))
    }

    fn is_linked_code(&self, package: PackageId) -> bool {
        !self.is_root(package) && !self.packages.is_external(package)
    }

    fn evaluates_arguments_in_caller(
        &self,
        site: ParsedSite<'_>,
        call: &CallSite,
        is_in_formula: bool,
    ) -> Result<bool> {
        let resolved = self.resolved_call(
            site.source,
            site.package,
            site.image,
            site.lexical_environment,
            call,
        )?;
        Ok(match resolved.callee() {
            ResolvedCallee::Local | ResolvedCallee::Conditional(_) => false,
            ResolvedCallee::Established { target, name } => match target {
                Resolution::Static(BindingTarget::Base) if is_in_formula => {
                    !takes_an_environment(name.as_str())
                }
                Resolution::Static(BindingTarget::Base) => {
                    let binding = name.as_str();
                    !self
                        .packages
                        .observe_callable(DispatchCallee::Base { binding })?
                        .exposes_arguments
                }
                Resolution::Static(BindingTarget::External { package, binding })
                    if matches!(
                        self.packages.name(*package).as_str(),
                        "stats" | "utils" | "methods"
                    ) =>
                {
                    is_in_formula
                        || !self
                            .packages
                            .observe_callable(DispatchCallee::Package {
                                package: *package,
                                binding,
                            })?
                            .exposes_arguments
                }
                Resolution::Static(
                    BindingTarget::Namespace { package, binding }
                    | BindingTarget::Imported { package, binding },
                ) => {
                    self.is_linked_code(*package)
                        && !self
                            .may_capture_its_arguments(&Function::installed(*package, binding))?
                }
                _ => false,
            },
        })
    }
}

fn takes_an_environment(function: &str) -> bool {
    matches!(
        function,
        "eval" | "evalq" | "local" | "with" | "within" | "delayedAssign"
    )
}
