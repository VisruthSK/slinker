use super::relocation::NamespaceCall;
use crate::ir::NamespaceOperation;
use crate::syntax::facts::Calls;
use crate::syntax::{CallSite, CallableName, ParsedRFile, StaticArg};
pub(super) use oak_semantic::arguments::{MatchScope, match_arguments};
use std::collections::BTreeSet;

#[cfg(test)]
#[path = "../../tests/unit/analysis/arguments.rs"]
mod tests;

pub(super) fn matched_arg_index<S>(
    arguments: &CallSite,
    formals: &[S],
    target: &str,
) -> Option<usize>
where
    S: AsRef<str>,
{
    let target_index = formals
        .iter()
        .position(|formal| formal.as_ref() == target)?;
    match_arguments(
        arguments
            .arguments
            .iter()
            .map(|argument| argument.name.as_deref()),
        formals,
        MatchScope::Projection,
    )
    .ok()?
    .argument(target_index)
}

pub(super) fn matched_static_arg<'a>(
    call: &'a CallSite,
    formals: &[&str],
    target: &str,
) -> Option<&'a StaticArg> {
    let index = matched_arg_index(call, formals, target)?;
    call.static_arg(index)
}

pub(super) fn declared_strings(
    parsed: &ParsedRFile,
    call: &CallSite,
    formals: &[&str],
    target: &str,
) -> Option<BTreeSet<String>> {
    let index = matched_arg_index(call, formals, target)?;
    let binding = call.arg_binding(index)?;
    parsed.string_domain_for(binding, call.scope)
}

pub(super) fn declared_callables(
    parsed: &ParsedRFile,
    call: &CallSite,
    index: usize,
) -> Option<BTreeSet<CallableName>> {
    let binding = call.arg_binding(index)?;
    parsed.callable_domain_for(binding, call.scope)
}

pub(super) fn static_string_arg(call: &CallSite) -> Option<&str> {
    let argument = match call.callee.as_str() {
        "requireNamespace" | "loadNamespace" | "getNamespace" | "asNamespace" => {
            namespace_formal(&call.callee)
                .and_then(|formal| matched_static_arg(call, &[formal], formal))
        }
        "packageVersion" => matched_static_arg(call, &["pkg"], "pkg"),
        "find.package" => matched_static_arg(call, &["package"], "package"),
        "UseMethod" => matched_static_arg(call, &["generic", "object"], "generic"),
        _ => call.static_arg(0),
    }?;
    match argument {
        StaticArg::String(value) => Some(value),
        StaticArg::Symbol(_) | StaticArg::Logical(_) => None,
    }
}

pub(super) fn namespace_formal(name: &str) -> Option<&'static str> {
    namespace_formals(name)?.first().copied()
}

pub(super) fn namespace_formals(name: &str) -> Option<&'static [&'static str]> {
    let operation = match name {
        "requireNamespace" => NamespaceCall::Require,
        "loadNamespace" => NamespaceCall::Operation(NamespaceOperation::Load),
        "getNamespace" => NamespaceCall::Operation(NamespaceOperation::Get),
        "asNamespace" => NamespaceCall::Operation(NamespaceOperation::As),
        _ => return None,
    };
    Some(operation.arguments().0)
}

pub(super) fn static_package_arg(call: &CallSite) -> Option<&str> {
    let argument = matched_static_arg(call, &["package"], "package")?;
    match argument {
        StaticArg::String(value) | StaticArg::Symbol(value) => Some(value),
        StaticArg::Logical(_) => None,
    }
}

pub(super) fn native_call_argument_index(call: &CallSite, position: usize) -> Option<usize> {
    if position == 0 {
        return None;
    }
    let selector = matched_arg_index(call, &[".NAME"], ".NAME")?;
    let mut current = 0;
    for index in 0..call.arg_count() {
        if index == selector || call.arg_name(index) == Some("PACKAGE") {
            continue;
        }
        current += 1;
        if current == position {
            return Some(index);
        }
    }
    None
}

pub(super) fn reflective_name_formals(
    callee: &str,
) -> Option<(&'static [&'static str], &'static str)> {
    match callee {
        "get" => Some((&["x", "pos", "envir", "mode", "inherits"], "x")),
        "get0" => Some((&["x", "envir", "mode", "inherits", "ifnotfound"], "x")),
        "exists" => Some((&["x", "where", "envir", "frame", "mode", "inherits"], "x")),
        "match.fun" => Some((&["FUN", "descend"], "FUN")),
        "mget" => Some((&["x", "envir", "mode", "ifnotfound", "inherits"], "x")),
        "do.call" => Some((&["what", "args", "quote", "envir"], "what")),
        "args" => Some((&["name"], "name")),
        "body" => Some((&["fun"], "fun")),
        "formals" => Some((&["fun", "envir"], "fun")),
        "registerS3method" => Some((&["genname", "class", "method", "envir"], "method")),
        ".S3method" => Some((&["generic", "class", "method"], "method")),
        _ => matched_function_formals(callee),
    }
}

pub(super) fn matched_function_formals(
    callee: &str,
) -> Option<(&'static [&'static str], &'static str)> {
    match callee {
        "lapply" | "sapply" | "vapply" => Some((&["X", "FUN"], "FUN")),
        "eapply" => Some((&["env", "FUN"], "FUN")),
        "apply" => Some((&["X", "MARGIN", "FUN"], "FUN")),
        "tapply" => Some((&["X", "INDEX", "FUN"], "FUN")),
        "outer" => Some((&["X", "Y", "FUN"], "FUN")),
        "sweep" => Some((&["x", "MARGIN", "STATS", "FUN"], "FUN")),
        "mapply" => Some((&["FUN"], "FUN")),
        "Map" | "Negate" => Some((&["f"], "f")),
        "Filter" => Some((&["f", "x"], "f")),
        "Find" | "Position" => Some((&["f", "x", "right", "nomatch"], "f")),
        "Reduce" => Some((&["f", "x", "init", "right", "accumulate", "simplify"], "f")),
        _ => None,
    }
}

pub(super) fn default_function(callee: &str) -> bool {
    matches!(callee, "body" | "formals" | "outer" | "sweep" | "tapply")
}

pub(super) fn looks_up_functions(callee: &str) -> bool {
    matches!(callee, "do.call" | "match.fun") || matched_function_formals(callee).is_some()
}

pub(super) fn takes_a_function(callee: &str) -> bool {
    looks_up_functions(callee)
        || matches!(
            callee,
            ".S3method" | "args" | "body" | "formals" | "registerS3method"
        )
}

pub(super) fn has_call_rules(package: &str, name: &str) -> bool {
    affects_or_reads_the_session(package, name)
        || queries_the_library_or_session(package, name)
        || takes_a_package_name(package, name)
        || returns_a_namespace(package, name)
        || match package {
            "base" => {
                evaluates_its_arguments(name)
                    || reflective_name_formals(name).is_some()
                    || matches!(
                        name,
                        ".C" | ".Call"
                            | ".External"
                            | ".External2"
                            | ".Fortran"
                            | "NextMethod"
                            | "UseMethod"
                            | "as.call"
                            | "as.name"
                            | "as.symbol"
                            | "assign"
                            | "bquote"
                            | "call"
                            | "deparse"
                            | "environment<-"
                            | "expression"
                            | "getOption"
                            | "library.dynam"
                            | "list2env"
                            | "makeActiveBinding"
                            | "match.arg"
                            | "match.call"
                            | "packageEvent"
                            | "parent.env<-"
                            | "parent.frame"
                            | "parse"
                            | "quote"
                            | "reg.finalizer"
                            | "registerNamespace"
                            | "remove"
                            | "rm"
                            | "setHook"
                            | "str2expression"
                            | "str2lang"
                            | "substitute"
                            | "sys.call"
                            | "sys.frame"
                            | "sys.frames"
                            | "unlockBinding"
                            | "unregisterNamespace"
                            | "with"
                            | "within"
                    )
            }
            "methods" => matches!(name, "existsFunction" | "getFunction"),
            "stats" => matches!(name, "as.formula" | "reformulate"),
            "utils" => matches!(name, "data" | "help" | "vignette"),
            _ => false,
        }
}

pub(super) fn builds_code_from_unread_names(calls: &Calls, call: &CallSite) -> bool {
    match call.callee.as_str() {
        "parse" | "str2expression" | "str2lang" => true,
        "call" => !matches!(
            matched_static_arg(call, &["name"], "name"),
            Some(StaticArg::String(_))
        ),
        "as.name" | "as.symbol" => !matches!(
            matched_static_arg(call, &["x"], "x"),
            Some(StaticArg::String(_))
        ),
        "as.call" => call
            .arg_span(0)
            .and_then(|span| calls.spanning(*span))
            .is_none_or(|list| {
                list.callee != "list"
                    || list
                        .arguments
                        .iter()
                        .filter_map(|argument| calls.spanning(argument.span?))
                        .any(|element| builds_code_from_unread_names(calls, element))
            }),
        _ => false,
    }
}

pub(super) fn affects_or_reads_the_session(package: &str, name: &str) -> bool {
    match package {
        "base" => {
            name.starts_with("print.")
                || matches!(
                    name,
                    ".Deprecated"
                        | ".NotYetUsed"
                        | ".libPaths"
                        | "RNGkind"
                        | "RNGversion"
                        | "Sys.setFileTime"
                        | "Sys.umask"
                        | "addTaskCallback"
                        | "attach"
                        | "detach"
                        | "file.create"
                        | "file.info"
                        | "file.mtime"
                        | "removeTaskCallback"
                        | "sample"
                        | "sample.int"
                        | "set.seed"
                        | "Sys.Date"
                        | "Sys.getlocale"
                        | "Sys.localeconv"
                        | "Sys.setLanguage"
                        | "Sys.setenv"
                        | "Sys.setlocale"
                        | "Sys.time"
                        | "Sys.unsetenv"
                        | "cat"
                        | "date"
                        | "dput"
                        | "dump"
                        | "l10n_info"
                        | "message"
                        | "options"
                        | "packageStartupMessage"
                        | "pipe"
                        | "print"
                        | "proc.time"
                        | "setwd"
                        | "shell"
                        | "system"
                        | "system2"
                        | "traceback"
                        | "warning"
                        | "write"
                        | "writeLines"
                )
        }
        "methods" => name == "show",
        "stats" => matches!(
            name,
            "r2dtable"
                | "rWishart"
                | "rbeta"
                | "rbinom"
                | "rcauchy"
                | "rchisq"
                | "rexp"
                | "rf"
                | "rgamma"
                | "rgeom"
                | "rhyper"
                | "rlnorm"
                | "rlogis"
                | "rmultinom"
                | "rnbinom"
                | "rnorm"
                | "rpois"
                | "rsignrank"
                | "rt"
                | "runif"
                | "rweibull"
                | "rwilcox"
        ),
        "utils" => matches!(
            name,
            "fileSnapshot"
                | "str"
                | "timestamp"
                | "txtProgressBar"
                | "write.csv"
                | "write.csv2"
                | "write.table"
        ),
        _ => false,
    }
}

pub(super) fn attached_provider(name: &str) -> Option<&'static str> {
    ["methods", "stats", "utils"].into_iter().find(|package| {
        affects_or_reads_the_session(package, name)
            || has_call_rules(package, name)
            || takes_a_package_name(package, name)
            || queries_the_library_or_session(package, name)
    })
}

fn writes_to_a_file(call: &CallSite) -> bool {
    let (formals, writes_a_file_by_default): (&[&str], _) = match call.callee.as_str() {
        "write" => (&["x", "file", "ncolumns", "append", "sep"], true),
        "dump" => (
            &["list", "file", "append", "control", "envir", "evaluate"],
            true,
        ),
        "write.csv" | "write.csv2" | "write.table" => (
            &[
                "x",
                "file",
                "append",
                "quote",
                "sep",
                "eol",
                "na",
                "dec",
                "row.names",
                "col.names",
                "qmethod",
                "fileEncoding",
            ],
            false,
        ),
        _ => return false,
    };
    match matched_arg_index(call, formals, "file") {
        Some(index) => matches!(
            call.static_arg(index),
            Some(StaticArg::String(file)) if !file.is_empty()
        ),
        None => writes_a_file_by_default && call.arg_count() == 1 && call.arg_name(0).is_none(),
    }
}

pub(super) fn assigns_into_the_global_environment(calls: &Calls, call: &CallSite) -> bool {
    let (formals, environments): (&[&str], &[&str]) = match call.callee.as_str() {
        "assign" => (
            &["x", "value", "pos", "envir", "inherits", "immediate"],
            &["pos", "envir"],
        ),
        "delayedAssign" => (&["x", "value", "eval.env", "assign.env"], &["assign.env"]),
        "makeActiveBinding" => (&["sym", "fun", "env"], &["env"]),
        "list2env" => (&["x", "envir", "parent"], &["envir"]),
        _ => return false,
    };
    environments.iter().any(|environment| {
        matched_arg_index(call, formals, environment)
            .and_then(|index| call.arguments.get(index))
            .is_some_and(|argument| {
                matches!(&argument.value, Some(StaticArg::Symbol(name)) if name.as_str() == ".GlobalEnv")
                    || argument
                        .span
                        .and_then(|span| calls.spanning(span))
                        .is_some_and(|environment| environment.callee == "globalenv")
            })
    })
}

pub(super) fn call_affects_or_reads_the_session(
    package: &str,
    name: &str,
    call: &CallSite,
) -> bool {
    affects_or_reads_the_session(package, name) && !writes_to_a_file(call)
}

pub(super) fn takes_a_package_name(package: &str, name: &str) -> bool {
    match package {
        "base" => matches!(
            name,
            "asNamespace"
                | "attachNamespace"
                | "find.package"
                | "getExportedValue"
                | "getNamespace"
                | "getNamespaceExports"
                | "getNamespaceImports"
                | "getNamespaceInfo"
                | "getNamespaceName"
                | "getNamespaceVersion"
                | "isNamespaceLoaded"
                | "library"
                | "loadNamespace"
                | "path.package"
                | "require"
                | "requireNamespace"
                | "system.file"
                | "unloadNamespace"
        ),
        "utils" => matches!(
            name,
            "assignInNamespace"
                | "citation"
                | "getFromNamespace"
                | "maintainer"
                | "packageDescription"
                | "packageVersion"
        ),
        _ => false,
    }
}

pub(super) fn queries_the_library_or_session(package: &str, name: &str) -> bool {
    match package {
        "base" => matches!(name, ".packages" | "loadedNamespaces"),
        "utils" => matches!(
            name,
            "argsAnywhere" | "getAnywhere" | "installed.packages" | "packageStatus" | "sessionInfo"
        ),
        _ => false,
    }
}

pub(super) fn returns_a_namespace(package: &str, name: &str) -> bool {
    package == "base" && matches!(name, "environment" | "parent.env" | "topenv")
}

pub(super) fn evaluates_its_arguments(name: &str) -> bool {
    matches!(
        name,
        "eval"
            | "evalq"
            | "eval.parent"
            | "Recall"
            | "get"
            | "get0"
            | "mget"
            | "exists"
            | "match.fun"
            | "do.call"
            | "delayedAssign"
            | "local"
            | "sys.function"
            | "args"
            | "body"
            | "formals"
            | "registerS3method"
            | ".S3method"
            | "as.function"
            | "body<-"
            | "formals<-"
            | "::"
            | ":::"
    )
}

pub(super) fn only_package_argument(
    call: &CallSite,
    formals: &[&str],
    package: &str,
    rewritable: &[&str],
) -> bool {
    if call.arguments.iter().any(|argument| {
        argument.name.is_none()
            && matches!(&argument.value, Some(StaticArg::Symbol(name)) if name == "...")
    }) {
        return false;
    }
    let Ok(matched) = match_arguments(
        call.arguments
            .iter()
            .map(|argument| argument.name.as_deref()),
        formals,
        MatchScope::Signature,
    ) else {
        return false;
    };
    let Some(primary) = formals.iter().position(|formal| *formal == package) else {
        return false;
    };
    if matched.argument(primary).is_none() {
        return false;
    }
    let consumed = formals
        .iter()
        .enumerate()
        .filter(|(_, formal)| **formal == package || rewritable.contains(formal))
        .filter_map(|(formal, _)| matched.argument(formal))
        .count();
    if consumed != call.arg_count() {
        return false;
    }
    let logical_control = match call.callee.as_str() {
        "requireNamespace" => Some("quietly"),
        "asNamespace" => Some("base.OK"),
        _ => None,
    };
    if let Some(control) = logical_control
        && let Some(argument) = formals
            .iter()
            .position(|formal| *formal == control)
            .and_then(|formal| matched.argument(formal))
    {
        return matches!(call.static_arg(argument), Some(StaticArg::Logical(_)));
    }
    true
}
