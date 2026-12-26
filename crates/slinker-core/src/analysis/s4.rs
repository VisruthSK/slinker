use super::state::AnalyzerState;
use crate::Result;
use crate::analysis::{Need, NodeId, RejectCode};
use crate::package::{BindingName, ImportSpec, PackageId, PackageProvider};
use crate::syntax::Span;
use std::collections::{BTreeSet, HashSet};

const CLASS_PREFIX: &str = ".__C__";
const METHODS_PREFIX: &str = ".__T__";

const INDEPENDENT_OF_CLASSES: &[&str] = &[
    ".hasSlot",
    "Quote",
    "allNames",
    "body<-",
    "el",
    "el<-",
    "elNamed",
    "elNamed<-",
    "evalSource",
    "existsFunction",
    "findFunction",
    "formalArgs",
    "functionBody",
    "functionBody<-",
    "getFunction",
    "hasArg",
    "isGrammarSymbol",
    "missingArg",
    "packageSlot",
    "slot",
    "substituteDirect",
];

const DEFINITIONS: &[&str] = &[
    "assignClassDef",
    "cacheMetaData",
    "evalOnLoad",
    "evalqOnLoad",
    "insertMethod",
    "removeClass",
    "removeGeneric",
    "removeMethod",
    "removeMethods",
    "resetClass",
    "resetGeneric",
    "sealClass",
    "setAs",
    "setClass",
    "setClassUnion",
    "setGeneric",
    "setGenericImplicit",
    "setGroupGeneric",
    "setIs",
    "setLoadAction",
    "setLoadActions",
    "setMethod",
    "setOldClass",
    "setRefClass",
    "setReplaceMethod",
    "setValidity",
];

#[derive(Clone)]
pub(super) struct FunctionUse {
    pub(super) node: NodeId,
    pub(super) package: PackageId,
    pub(super) binding: Option<BindingName>,
    pub(super) function: Option<BindingName>,
    pub(super) span: Option<Span>,
}

impl FunctionUse {
    fn calls_any_of(&self, functions: &[&str]) -> bool {
        self.function
            .as_ref()
            .is_some_and(|function| functions.contains(&function.as_str()))
    }
}

pub(crate) fn class_named_by(binding: &str) -> Option<&str> {
    binding
        .strip_prefix(CLASS_PREFIX)
        .filter(|class| !class.is_empty())
}

struct MethodTable<'a> {
    generic: &'a str,
    owner: &'a str,
}

impl<'a> MethodTable<'a> {
    fn of(binding: &'a str) -> Option<Self> {
        let (generic, owner) = binding.strip_prefix(METHODS_PREFIX)?.rsplit_once(':')?;
        Some(Self { generic, owner })
    }
}

fn describes_s4(binding: &str) -> bool {
    class_named_by(binding).is_some() || MethodTable::of(binding).is_some()
}

impl<P: PackageProvider> AnalyzerState<P> {
    pub(super) fn observe_external_use(&self, provider: PackageId, function_use: FunctionUse) {
        if self.packages.name(provider) == "methods" {
            self.observe_class_use(function_use);
        } else {
            self.observe_frame_use(provider, function_use);
        }
    }

    pub(super) fn observe_class_use(&self, class_use: FunctionUse) {
        if !class_use.calls_any_of(INDEPENDENT_OF_CLASSES) {
            self.class_uses.lock().push(class_use);
        }
    }

    pub(super) fn finalize_s4(&self) -> Result<()> {
        let mut analyzed = self.encountered.lock().clone();
        analyzed.insert(self.root);
        for package in self.with_imports(analyzed.clone(), |package| {
            !self.packages.is_external(package)
        })? {
            if self.packages.is_external(package) {
                continue;
            }
            let index = self.packages.index(package)?;
            for table in index
                .binding_names
                .iter()
                .filter_map(|binding| MethodTable::of(binding))
            {
                self.check_method_table(package, &table)?;
            }
            if self.is_root(package) && index.s4.exports {
                let node = self.need_node(&Need::Activation { package });
                self.diagnostic(
                    node,
                    package,
                    None,
                    RejectCode::ObjectSystem,
                    "exports S4 classes or methods, which the generated NAMESPACE does not declare",
                    None,
                );
            }
        }
        let uses = std::mem::take(&mut *self.class_uses.lock());
        let methods = self.packages.resolve("methods")?;
        let provided = methods
            .map(|methods| self.packages.index(methods))
            .transpose()?;
        let mut missing = None;
        for class_use in uses {
            let reason = if self.imports_generic(&class_use)? {
                "is imported by importMethodsFrom(), which is not reproduced".to_owned()
            } else if class_use.function.as_ref().is_some_and(|function| {
                !provided
                    .as_ref()
                    .is_some_and(|index| index.binding_names.contains(function))
            }) {
                continue;
            } else if !self.is_root(class_use.package) && class_use.calls_any_of(DEFINITIONS) {
                "changes S4 classes or methods from a Linked package".to_owned()
            } else {
                if missing.is_none() {
                    missing = Some(self.package_with_missing_s4(&analyzed)?);
                }
                let Some(Some(package)) = missing else {
                    continue;
                };
                format!(
                    "uses S4 classes or methods, and those of package `{}` are not reproduced",
                    self.packages.name(package)
                )
            };
            self.diagnostic(
                class_use.node,
                class_use.package,
                class_use.binding.as_deref(),
                RejectCode::ObjectSystem,
                match &class_use.function {
                    Some(function) => format!("`{function}` {reason}"),
                    None => format!("the methods namespace, used as a value, {reason}"),
                },
                class_use.span,
            );
        }
        Ok(())
    }

    fn imports_generic(&self, class_use: &FunctionUse) -> Result<bool> {
        Ok(self
            .packages
            .index(class_use.package)?
            .s4
            .method_imports
            .iter()
            .any(|import| match import {
                ImportSpec::All { package, .. } => package != "methods",
                ImportSpec::From { package, bindings } => {
                    package != "methods"
                        && bindings
                            .iter()
                            .any(|binding| Some(&binding.local) == class_use.function.as_ref())
                }
            }))
    }

    fn package_with_missing_s4(&self, analyzed: &HashSet<PackageId>) -> Result<Option<PackageId>> {
        let kept = self.with_imports(self.external.lock().clone(), |package| {
            !self.packages.is_platform(package)
        })?;
        let loaded = self.with_imports(analyzed.clone(), |package| {
            !self.packages.is_platform(package)
        })?;
        for &package in loaded.difference(&kept) {
            if self.is_root(package) || self.packages.name(package) == "methods" {
                continue;
            }
            let index = self.packages.index(package)?;
            if index.binding_names.iter().any(|name| describes_s4(name)) {
                return Ok(Some(package));
            }
        }
        Ok(None)
    }

    pub(super) fn with_imports(
        &self,
        packages: impl IntoIterator<Item = PackageId>,
        follow: impl Fn(PackageId) -> bool,
    ) -> Result<BTreeSet<PackageId>> {
        let mut pending = packages.into_iter().collect::<Vec<_>>();
        let mut loaded = BTreeSet::new();
        while let Some(package) = pending.pop() {
            if !loaded.insert(package) || !follow(package) {
                continue;
            }
            let index = self.packages.index(package)?;
            for import in index
                .imports
                .iter()
                .chain(&index.s4.class_imports)
                .chain(&index.s4.method_imports)
            {
                let (ImportSpec::All { package: name, .. }
                | ImportSpec::From { package: name, .. }) = import;
                pending.extend(self.packages.resolve(name)?);
            }
        }
        Ok(loaded)
    }

    fn check_method_table(&self, package: PackageId, table: &MethodTable<'_>) -> Result<()> {
        let owner = self.packages.resolve(table.owner)?;
        let owner_is_external = owner.is_none_or(|owner| self.packages.is_external(owner));
        let message = if self.is_root(package) {
            if owner_is_external || owner == Some(package) {
                return Ok(());
            }
            format!(
                "defines S4 methods for `{}` of Linked package `{}`, which is not reproduced",
                table.generic, table.owner
            )
        } else if owner_is_external {
            format!(
                "registers S4 methods for `{}` of package `{}` when it loads, which is not reproduced",
                table.generic, table.owner
            )
        } else {
            return Ok(());
        };
        let node = self.need_node(&Need::Activation { package });
        self.diagnostic(node, package, None, RejectCode::ObjectSystem, message, None);
        Ok(())
    }
}
