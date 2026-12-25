use super::dynamic_names::SkippedValue;
use super::resolution::{BindingTarget, OpenReason, Resolution};
use super::state::AnalyzerState;
use crate::Result;
use crate::package::{BindingName, EnvironmentLabel, PackageId, PackageImage, PackageProvider};
use crate::syntax::{CallSite, CalledFunction, CalleeKind, FunctionOrigin};
use std::sync::Arc;

#[derive(Clone, Debug)]
pub(super) enum ResolvedCallee {
    Local,
    Conditional(Resolution),
    Established {
        target: Resolution,
        name: BindingName,
    },
}

pub(super) struct ResolvedCall {
    pub(super) source: crate::syntax::SourceId,
    callee: ResolvedCallee,
    call: CallSite,
}

impl ResolvedCall {
    pub(super) fn callee(&self) -> &ResolvedCallee {
        &self.callee
    }
    pub(super) fn syntax(&self) -> &CallSite {
        &self.call
    }
    pub(super) fn target(&self) -> Option<&Resolution> {
        match &self.callee {
            ResolvedCallee::Local => None,
            ResolvedCallee::Conditional(target) | ResolvedCallee::Established { target, .. } => {
                Some(target)
            }
        }
    }

    pub(super) fn base(&self) -> bool {
        matches!(
            self.callee,
            ResolvedCallee::Established {
                target: Resolution::Static(BindingTarget::Base),
                ..
            }
        )
    }

    pub(super) fn name(&self) -> Option<&BindingName> {
        match &self.callee {
            ResolvedCallee::Established { name, .. } => Some(name),
            ResolvedCallee::Local | ResolvedCallee::Conditional(_) => None,
        }
    }
}

impl<P: PackageProvider> AnalyzerState<P> {
    fn always_holds_a_function(
        &self,
        current: PackageId,
        image: &PackageImage,
        environment: &EnvironmentLabel,
        call: &CallSite,
    ) -> Result<bool> {
        let Some(functions) = &call.callee_functions else {
            return Ok(false);
        };
        for function in functions {
            let is_function = match function {
                CalledFunction::Written(FunctionOrigin::Literal) => true,
                CalledFunction::Written(FunctionOrigin::Named(callable)) => {
                    let resolution =
                        self.declared_callable_resolution(current, image, environment, callable)?;
                    self.resolves_to_function(&resolution, &callable.name)?
                }
                CalledFunction::Returned(_) => false,
            };
            if !is_function {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub(super) fn resolved_call(
        &self,
        source: crate::syntax::SourceId,
        current: PackageId,
        image: &PackageImage,
        environment: &EnvironmentLabel,
        call: &CallSite,
    ) -> Result<Arc<ResolvedCall>> {
        if let Some(known) = self.calls.lock().get(&(source, call.id())).cloned() {
            return Ok(known);
        }
        let is_local = call.callee_kind == CalleeKind::DefinitelyLexical;
        let resolved = if is_local
            && (!self.packages.is_base_function(&call.callee)
                || self.always_holds_a_function(current, image, environment, call)?)
            || environment.is_unsupported() && call.qualification.is_none()
        {
            ResolvedCallee::Local
        } else {
            let target = match call.qualified_package() {
                Some("base") => Resolution::Static(BindingTarget::Base),
                Some(name) => match self.program_package(current, name)? {
                    Some(package) => {
                        let index = self.packages.index(package)?;
                        let (package, binding) = match &call.qualification {
                            Some(crate::syntax::QualifiedCall::Exported(_)) => self
                                .defining_binding(
                                    package,
                                    index
                                        .exports
                                        .get(call.callee.as_str())
                                        .cloned()
                                        .unwrap_or_else(|| call.callee.clone().into()),
                                )?,
                            _ => (package, call.callee.clone().into()),
                        };
                        if self.packages.is_external(package) {
                            Resolution::Static(BindingTarget::External { package, binding })
                        } else {
                            Resolution::Static(BindingTarget::Namespace { package, binding })
                        }
                    }
                    None => Resolution::OpenDynamic(OpenReason::MissingPackage {
                        package: name.into(),
                        binding: Some(call.callee.clone().into()),
                    }),
                },
                None => {
                    let resolved =
                        self.resolve_function_name(current, image, environment, &call.callee)?;
                    let named =
                        self.resolve_lexical_name(current, image, environment, &call.callee)?;
                    let is_imported = match &named {
                        Resolution::Static(
                            BindingTarget::Imported { package, binding }
                            | BindingTarget::External { package, binding },
                        ) => {
                            self.packages.is_base_binding(&call.callee)
                                && self.holds_value(*package, binding)?
                        }
                        _ => false,
                    };
                    if resolved != named || is_imported {
                        self.dynamic_names
                            .lock()
                            .observe_skipped_value(SkippedValue {
                                package: current,
                                name: call.callee.clone().into(),
                                is_imported,
                            });
                    }
                    resolved
                }
            };
            if is_local || call.callee_kind == CalleeKind::ConditionalFallthrough {
                ResolvedCallee::Conditional(target)
            } else {
                let name = match &target {
                    Resolution::Static(
                        BindingTarget::Namespace { binding, .. }
                        | BindingTarget::Imported { binding, .. }
                        | BindingTarget::Private { binding, .. }
                        | BindingTarget::Native { binding, .. }
                        | BindingTarget::External { binding, .. },
                    ) => binding.clone(),
                    _ => call.callee.clone().into(),
                };
                let target = match target {
                    Resolution::Static(BindingTarget::External { package, .. })
                        if self.packages.name(package) == "base" =>
                    {
                        Resolution::Static(BindingTarget::Base)
                    }
                    target => target,
                };
                ResolvedCallee::Established { target, name }
            }
        };
        Ok(Arc::clone(
            self.calls
                .lock()
                .entry((source, call.id()))
                .or_insert_with(|| {
                    Arc::new(ResolvedCall {
                        source,
                        callee: resolved,
                        call: call.clone(),
                    })
                }),
        ))
    }
}
