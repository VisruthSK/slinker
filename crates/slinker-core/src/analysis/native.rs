use super::NodeId;
use super::arguments::{
    declared_callables, matched_arg_index, matched_static_arg, native_call_argument_index,
};
use super::relocation::PendingRelocation;
use super::resolution::{BindingTarget, OpenReason, Resolution};
use super::s4::ClassUse;
use super::state::{AnalyzerState, NativeCallbackContext, ParsedSite};
use crate::Result;
use crate::analysis::{EdgeKind, Need, RejectCode};
use crate::ir::ExternalBindingAccess;
use crate::package::EnvironmentLabel;
use crate::package::{BindingName, ClassName, ComponentName, NativeComponent};
use crate::package::{
    NameLookup, NativeInterface, NativeLibrary, NativeRoutineSummary, NativeSafety, PackageId,
    PackageImage, PackageIndex, PackageProvider,
};
use crate::syntax::{CallSite, CallableName, Span, StaticArg};
use std::collections::HashMap;

struct CallbackSite<'a> {
    node: NodeId,
    package: PackageId,
    binding: &'a str,
    selector: &'a str,
    position: usize,
    span: &'a Span,
}

impl<P: PackageProvider> AnalyzerState<P> {
    fn native_selector(call: &CallSite) -> Option<&str> {
        let index = matched_arg_index(call, &[".NAME"], ".NAME")?;
        match call.static_arg(index)? {
            StaticArg::Symbol(name) | StaticArg::String(name) => Some(name.as_str()),
            StaticArg::Logical(_) => None,
        }
    }

    fn native_summary_for_selector<'a>(
        native: &'a NativeComponent,
        selector: &str,
        summaries: &'a [NativeRoutineSummary],
    ) -> Option<&'a NativeRoutineSummary> {
        summaries.iter().find(|summary| {
            summary.selector == selector
                || native
                    .bindings()
                    .any(|symbol| symbol.binding == selector && symbol.symbol == summary.selector)
        })
    }

    pub(super) fn native_call_classes(
        &self,
        site: ParsedSite<'_>,
        call: &CallSite,
    ) -> Result<NativeCallClasses> {
        let Some(component) = self.native_component_for_call(
            site.package,
            site.image,
            site.lexical_environment,
            call,
        )?
        else {
            return Ok(NativeCallClasses::Unknown);
        };
        let returned = site
            .image
            .index
            .dynlibs
            .iter()
            .find(|native| native.name == component)
            .and_then(|native| match &native.safety {
                NativeSafety::Safe(facts) => facts.returned_classes.clone(),
                NativeSafety::Summarized(summaries) => Self::native_summary_for_selector(
                    native,
                    Self::native_selector(call)?,
                    summaries,
                )?
                .returned_classes
                .clone(),
                NativeSafety::Unproven(_) | NativeSafety::Unsupported(_) => None,
            });
        Ok(returned.map_or(NativeCallClasses::Unknown, NativeCallClasses::Known))
    }

    pub(super) fn process_native_routine_callbacks(
        &self,
        context: NativeCallbackContext<'_>,
    ) -> Result<()> {
        let NativeCallbackContext {
            owner: callback_owner,
            package: current,
            image,
            binding,
            lexical_environment,
            component,
            parsed,
            call,
        } = context;
        let Some(native) = image
            .index
            .dynlibs
            .iter()
            .find(|native| native.name == component)
        else {
            return Ok(());
        };
        let NativeSafety::Summarized(summaries) = &native.safety else {
            return Ok(());
        };
        let Some(selector) = Self::native_selector(call) else {
            return Ok(());
        };
        let native_node = self.need_node(&Need::Native {
            package: current,
            component: component.to_owned().into(),
        });
        let Some(summary) = Self::native_summary_for_selector(native, selector, summaries) else {
            self.diagnostic(
                native_node,
                current,
                Some(binding),
                RejectCode::UnknownNativeEffects,
                format!("native routine `{selector}` in `{component}` has no semantic summary"),
                Some(call.span.in_source(parsed.source)),
            );
            return Ok(());
        };

        for &position in &summary.callback_arguments {
            if position == 0 {
                self.diagnostic(
                    native_node,
                    current,
                    Some(binding),
                    RejectCode::UnknownNativeEffects,
                    format!("native routine `{selector}` has invalid callback argument position 0"),
                    Some(call.span.in_source(parsed.source)),
                );
                continue;
            }
            let callback_index = native_call_argument_index(call, position);
            let callback = callback_index.and_then(|index| call.static_arg(index));
            let Some(StaticArg::Symbol(callback_name)) = callback else {
                self.diagnostic(
                    native_node,
                    current,
                    Some(binding),
                    RejectCode::UnknownNativeEffects,
                    format!(
                        "native routine `{selector}` invokes callback argument #{position}, but the call site does not supply a statically known R callable"
                    ),
                    Some(call.span.in_source(parsed.source)),
                );
                continue;
            };
            if callback_index.is_some_and(|index| call.arg_is_local_closure(index)) {
                self.depend(
                    native_node,
                    callback_owner,
                    EdgeKind::Callback,
                    format!("native routine `{selector}` invokes locally defined callback argument #{position} `{callback_name}`"),
                    Some(call.span.in_source(parsed.source)),
                );
                continue;
            }

            let resolution =
                self.resolve_lexical_name(current, image, lexical_environment, callback_name)?;
            let declared = callback_index.and_then(|index| declared_callables(parsed, call, index));
            let site = CallbackSite {
                node: native_node,
                package: current,
                binding,
                selector,
                position,
                span: &call.span.in_source(parsed.source),
            };
            match declared {
                Some(callables) => {
                    for callable in callables {
                        let resolution = self.declared_callable_resolution(
                            current,
                            image,
                            lexical_environment,
                            &callable,
                        )?;
                        self.require_native_callback(&site, &callable.name, resolution);
                    }
                }
                None => self.require_native_callback(&site, callback_name, resolution),
            }
        }
        Ok(())
    }

    pub(super) fn declared_callable_resolution(
        &self,
        current: PackageId,
        image: &PackageImage,
        lexical_environment: &EnvironmentLabel,
        callable: &CallableName,
    ) -> Result<Resolution> {
        let Some(name) = &callable.package else {
            return self.resolve_lexical_name(current, image, lexical_environment, &callable.name);
        };
        let binding = callable.name.clone();
        Ok(match self.program_package(current, name)? {
            None => Resolution::OpenDynamic(OpenReason::MissingPackage {
                package: name.as_str().into(),
                binding: Some(callable.name.as_str().into()),
            }),
            Some(package) if self.packages.is_external(package) => {
                self.external.lock().insert(package);
                Resolution::Static(BindingTarget::External { package, binding })
            }
            Some(package) => Resolution::Static(BindingTarget::Imported { package, binding }),
        })
    }

    fn require_native_callback(
        &self,
        site: &CallbackSite<'_>,
        callback_name: &str,
        resolution: Resolution,
    ) {
        let &CallbackSite {
            node: native_node,
            package: current,
            binding,
            selector,
            position,
            span: call_span,
        } = site;
        match resolution {
                Resolution::Static(BindingTarget::Namespace { package, binding: callback }) => self.require_at(
                    native_node,
                    Need::Binding { package, binding: callback.clone() },
                    EdgeKind::Callback,
                    format!("native routine `{selector}` invokes argument #{position} as R binding `{callback}`"),
                    Some(call_span.clone()),
                ),
                Resolution::Static(BindingTarget::Private { package, environment, binding: callback }) => self.require_at(
                    native_node,
                    Need::PrivateBinding { package, environment: environment.clone(), binding: callback.clone() },
                    EdgeKind::Callback,
                    format!("native routine `{selector}` invokes argument #{position} as private R binding `{callback}` in {environment}"),
                    Some(call_span.clone()),
                ),
                Resolution::Static(BindingTarget::Imported { package, binding: callback }) => {
                    self.require_at(
                        native_node,
                        Need::Activation { package },
                        EdgeKind::Callback,
                        format!("native callback `{callback}` requires imported namespace activation"),
                        Some(call_span.clone()),
                    );
                    self.require_at(
                        native_node,
                        Need::Binding { package, binding: callback.clone() },
                        EdgeKind::Callback,
                        format!("native routine `{selector}` invokes imported callback argument #{position} `{callback}`"),
                        Some(call_span.clone()),
                    );
                }
                Resolution::Static(BindingTarget::External { package, binding: callback }) => {
                    self.observe_external_class_use(package, ClassUse {
                        node: native_node,
                        package: current,
                        binding: Some(binding.into()),
                        function: Some(callback.clone()),
                        span: Some(call_span.clone()),
                    });
                    let target = self.external_binding(
                        package,
                        &callback,
                        ExternalBindingAccess::Exported,
                        Some(call_span.clone()),
                    );
                    self.depend(
                        native_node,
                        target,
                        EdgeKind::Callback,
                        format!("native routine `{selector}` invokes External callback argument #{position} `{callback}`"),
                        Some(call_span.clone()),
                    );
                }
                Resolution::Static(BindingTarget::Base) => {}
                Resolution::Static(BindingTarget::Native { .. } |
BindingTarget::Metadata { .. }) |
Resolution::OpenDynamic(OpenReason::MissingPackage { .. } |
OpenReason::Unresolved(_)) => self.diagnostic(
                    native_node,
                    current,
                    Some(binding),
                    RejectCode::UnknownNativeEffects,
                    format!(
                        "native routine `{selector}` invokes callback argument #{position} `{callback_name}`, but its R callable identity is not statically linkable"
                    ),
                    Some(call_span.clone()),
                ),
            }
    }

    pub(super) fn linked_native_selector(
        &self,
        source_id: crate::syntax::SourceId,
        from: NodeId,
        current: PackageId,
        image: &PackageImage,
        call: &CallSite,
        component: &str,
    ) {
        let Some(index) = matched_arg_index(call, &[".NAME"], ".NAME") else {
            return;
        };
        let Some(StaticArg::String(symbol)) = call.static_arg(index) else {
            return;
        };
        let Some(native) = image
            .index
            .dynlibs
            .iter()
            .find(|native| native.name == component)
        else {
            return;
        };
        let names_other_library = call.arguments.iter().any(|argument| {
            argument.name.as_deref() == Some("PACKAGE")
                && !matches!(&argument.value, Some(StaticArg::String(library)) if library == component)
        });
        let registered = NativeInterface::of_callee(&call.callee)
            .zip(native.library.routines())
            .filter(|(interface, routines)| {
                routines
                    .of(*interface)
                    .iter()
                    .any(|routine| routine.name == *symbol)
            })
            .map(|(interface, _)| interface);
        let source = call.arg_span(index).map(|r| r.in_source(source_id));
        match (native.library.name_lookup(), source, registered) {
            (Some(NameLookup::Forced), _, _) if !names_other_library => {}
            (Some(NameLookup::Allowed), Some(source), Some(interface)) if !names_other_library => {
                self.relocations.lock().push(PendingRelocation::NativeSymbol {
                    source,
                    package: current,
                    component: component.into(),
                    symbol: symbol.into(),
                    interface,
                });
            }
            _ => self.diagnostic(
                from,
                current,
                None,
                RejectCode::UnknownNativeLookup,
                format!(
                    "{} selector \"{symbol}\" of Linked `{component}` cannot preserve registered lookup and argument validation through its own DLL copy",
                    call.callee
                ),
                Some(call.span.in_source(source_id)),
            ),
        }
    }

    pub(super) fn linked_native_symbol_query(
        &self,
        source_id: crate::syntax::SourceId,
        from: NodeId,
        current: PackageId,
        image: &PackageImage,
        binding: &str,
        call: &CallSite,
    ) {
        let formals = ["name", "PACKAGE", "unlist", "withRegistrationInfo"];
        let library = matched_arg_index(call, &formals, "PACKAGE");
        match library.map(|index| (index, call.static_arg(index))) {
            None => {
                let Some(StaticArg::String(symbol)) = matched_static_arg(call, &formals, "name")
                else {
                    return;
                };
                if image.index.dynlibs.iter().any(|native| {
                    matches!(
                        &native.library,
                        NativeLibrary::Loaded {
                            name_lookup: NameLookup::Allowed,
                            routines,
                            ..
                        } if routines.names().contains(symbol.as_str())
                    )
                }) {
                    self.diagnostic(
                        from,
                        current,
                        None,
                        RejectCode::UnknownNativeLookup,
                        format!(
                            "getNativeSymbolInfo(\"{symbol}\") searches every loaded DLL, including another copy of this Linked package's"
                        ),
                        Some(call.span.in_source(source_id)),
                    );
                }
            }
            Some((index, Some(StaticArg::String(library)))) => {
                let Some(native) = image
                    .index
                    .dynlibs
                    .iter()
                    .find(|native| native.name == *library)
                else {
                    return;
                };
                match (
                    native.library.name_lookup(),
                    call.arg_span(index).map(|r|r.in_source(source_id)),
                ) {
                    (Some(NameLookup::Forced), _) => {}
                    (Some(NameLookup::Allowed), Some(source)) => {

                        self.relocations.lock().push(PendingRelocation::NativeLibrary {
                            source,
                            package: current,
                            component: library.as_str().into(),
                        });
                    }
                    _ => self.diagnostic(
                        from,
                        current,
                        None,
                        RejectCode::UnknownNativeLookup,
                        format!(
                            "getNativeSymbolInfo() names Linked DLL `{library}`, which cannot be resolved through its own copy"
                        ),
                        Some(call.span.in_source(source_id)),
                    ),
                }
            }
            Some(_) => self.diagnostic(
                from,
                current,
                Some(binding),
                RejectCode::DynamicLookup,
                "getNativeSymbolInfo() with a computed PACKAGE can name a Linked DLL",
                Some(call.span.in_source(source_id)),
            ),
        }
    }

    pub(super) fn native_component_for_call(
        &self,
        current: PackageId,
        image: &PackageImage,
        lexical_environment: &EnvironmentLabel,
        call: &CallSite,
    ) -> Result<Option<ComponentName>> {
        let Some(selector_index) = matched_arg_index(call, &[".NAME"], ".NAME") else {
            return Ok(None);
        };
        let Some(selector) = call.static_arg(selector_index) else {
            return Ok(None);
        };
        if let StaticArg::String(symbol) = selector {
            let mut components = image
                .index
                .dynlibs
                .iter()
                .filter(|native| native.bindings().any(|binding| binding.symbol == *symbol));
            let Some(component) = components.next() else {
                return Ok(None);
            };
            if components.next().is_some() {
                return Ok(None);
            }
            return Ok(Some(component.name.clone()));
        }

        let StaticArg::Symbol(name) = selector else {
            return Ok(None);
        };
        match self.resolve_lexical_name(current, image, lexical_environment, name)? {
            Resolution::Static(BindingTarget::Native {
                component, binding, ..
            }) => {
                let routine = image
                    .index
                    .dynlibs
                    .iter()
                    .find(|native| native.name == component)
                    .and_then(|native| {
                        let symbol = native
                            .bindings()
                            .find(|symbol| symbol.binding == binding)?
                            .symbol;
                        let interface = NativeInterface::of_callee(&call.callee)?;
                        native
                            .library
                            .routines()?
                            .of(interface)
                            .iter()
                            .find(|routine| routine.name == symbol)
                    });
                if !self.is_root(current)
                    && let Some(parameters) = routine.and_then(|routine| routine.parameters)
                {
                    let arguments = call
                        .arguments
                        .iter()
                        .enumerate()
                        .filter(|(index, argument)| {
                            *index != selector_index
                                && argument.name.as_deref() != Some("PACKAGE")
                                && !(matches!(call.callee.as_str(), ".C" | ".Fortran")
                                    && matches!(
                                        argument.name.as_deref(),
                                        Some("NAOK" | "DUP" | "ENCODING")
                                    ))
                        })
                        .count();
                    let dots = call.arguments.iter().any(|argument| matches!(&argument.value, Some(StaticArg::Symbol(name)) if name == "..."));
                    if dots || usize::try_from(parameters).ok() != Some(arguments) {
                        return Ok(None);
                    }
                }
                Ok(Some(component))
            }
            Resolution::Static(
                BindingTarget::Namespace { .. }
                | BindingTarget::Private { .. }
                | BindingTarget::Imported { .. }
                | BindingTarget::External { .. }
                | BindingTarget::Metadata { .. }
                | BindingTarget::Base,
            )
            | Resolution::OpenDynamic(_) => Ok(None),
        }
    }
}

pub(super) enum NativeCallClasses {
    Unknown,
    Known(Vec<ClassName>),
}

#[derive(Clone, Debug, Default)]
pub(super) struct NativeBindingIndex {
    owners: HashMap<BindingName, Option<ComponentName>>,
}

impl NativeBindingIndex {
    pub(super) fn new(index: &PackageIndex) -> Self {
        let mut owners = HashMap::<BindingName, Option<ComponentName>>::new();
        for component in &index.dynlibs {
            for symbol in component.bindings() {
                owners
                    .entry(symbol.binding)
                    .and_modify(|owner| {
                        if owner.as_ref() != Some(&component.name) {
                            *owner = None;
                        }
                    })
                    .or_insert_with(|| Some(component.name.clone()));
            }
        }
        Self { owners }
    }

    pub(super) fn sole_component(&self, binding: &str) -> Option<&ComponentName> {
        self.owners.get(binding)?.as_ref()
    }
}
