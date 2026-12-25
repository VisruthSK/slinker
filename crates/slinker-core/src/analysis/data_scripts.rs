use super::arguments::{evaluates_its_arguments, takes_a_package_name};
use crate::Result;
use crate::package::store::PackageProvider;
use crate::syntax::{CalleeKind, FunctionOrigin, OakParser, SourceKey, Sources};
use std::path::Path;

pub(super) const R_PACKAGES: [&str; 14] = [
    "base",
    "compiler",
    "datasets",
    "grDevices",
    "graphics",
    "grid",
    "methods",
    "parallel",
    "splines",
    "stats",
    "stats4",
    "tcltk",
    "tools",
    "utils",
];
const ATTACHED_PACKAGES: [&str; 5] = ["graphics", "grDevices", "methods", "stats", "utils"];

pub(crate) fn data_script_issues(
    packages: &impl PackageProvider,
    root: &str,
    source_root: &Path,
) -> Result<Vec<String>> {
    let directory = source_root.join("data");
    if !directory.is_dir() {
        return Ok(Vec::new());
    }
    let mut scripts = std::fs::read_dir(&directory)
        .and_then(|entries| {
            entries
                .map(|entry| entry.map(|entry| entry.path()))
                .collect::<std::io::Result<Vec<_>>>()
        })
        .map_err(|source| crate::Error::Io {
            path: directory.clone(),
            source,
        })?;
    scripts.retain(|path| {
        path.extension()
            .is_some_and(|extension| extension == "R" || extension == "r")
    });
    scripts.sort();
    let mut issues = Vec::new();
    for path in scripts {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let Ok(text) = std::fs::read_to_string(&path) else {
            issues.push(format!("Root data/{name} is not UTF-8 text"));
            continue;
        };
        let mut sources = Sources::default();
        let source = sources.add(
            crate::package::PackageName::from(root),
            SourceKey::Binding(name.as_ref().into()),
            text.clone(),
        );
        let Ok(parsed) = OakParser.parse_binding(source, &text) else {
            issues.push(format!("Root data/{name} could not be parsed"));
            continue;
        };
        let mut outside = std::collections::BTreeSet::new();
        for expression in &parsed.expressions {
            for reference in &expression.package_refs {
                if !R_PACKAGES.contains(&reference.package.as_str()) {
                    outside.insert(format!("{}::{}", reference.package, reference.symbol));
                }
            }
            for call in &expression.calls {
                if call.callee_kind != CalleeKind::DefinitelyLexical
                    && call.qualified_package().is_none()
                    && !is_plain_r_function(packages, &call.callee)?
                {
                    outside.insert(call.callee.to_string());
                }
                for function in call
                    .arguments
                    .iter()
                    .flat_map(|argument| argument.functions.iter().flatten())
                {
                    if let FunctionOrigin::Named(function) = function
                        && function.package.is_none()
                        && !is_plain_r_function(packages, function.name.as_str())?
                        && !parsed
                            .expressions
                            .iter()
                            .flat_map(|expression| &expression.calls)
                            .any(|call| {
                                call.callee.as_str() == function.name.as_str()
                                    && call.callee_kind == CalleeKind::DefinitelyLexical
                            })
                    {
                        outside.insert(function.name.to_string());
                    }
                }
            }
        }
        issues.extend(outside.into_iter().map(|function| {
            format!("Root data/{name} uses `{function}`, which slinker does not analyze in a data script")
        }));
    }
    Ok(issues)
}

fn is_plain_r_function(packages: &impl PackageProvider, name: &str) -> Result<bool> {
    if packages.target_environment().base_bindings.contains(name) {
        return Ok(!evaluates_its_arguments(name)
            && !takes_a_package_name("base", name)
            && !matches!(name, "source" | "sys.source"));
    }
    if takes_a_package_name("utils", name) {
        return Ok(false);
    }
    for package in ATTACHED_PACKAGES {
        if let Some(installed) = packages.locate(package)?
            && packages
                .index(&installed)?
                .exports
                .keys()
                .any(|export| export.as_str() == name)
        {
            return Ok(true);
        }
    }
    Ok(false)
}
