use super::package::SourcePackage;
use std::fs;
use std::io;
use std::path::Path;

const DIRECTORIES_R_ONLY_COPIES_OR_PARSES: &[&str] = &[
    "R", "data-raw", "demo", "docs", "exec", "inst", "man", "pkgdown", "po", "revdep", "tests",
    "tools",
];

const TOP_LEVEL_SCRIPTS: &[&str] = &["configure", "cleanup"];

// R evaluates package code in the building or installing process for `\Sexpr` in help pages,
// vignettes, data scripts, `install.libs.R` and calls in `NAMESPACE`. Saved objects in `data` and
// `sysdata` can load other packages there.
pub(super) fn runs_its_own_code(package: &SourcePackage) -> io::Result<bool> {
    let root = &package.root;
    if package.description.field("RdMacros").is_some()
        || evaluates_a_call(&fs::read(root.join("NAMESPACE"))?)
        || root.join("inst/doc").exists()
    {
        return Ok(true);
    }
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let inert = if entry.file_type()?.is_dir() {
            name.starts_with('.') || DIRECTORIES_R_ONLY_COPIES_OR_PARSES.contains(&name.as_ref())
        } else {
            !TOP_LEVEL_SCRIPTS
                .iter()
                .any(|script| name.starts_with(script))
        };
        if !inert {
            return Ok(true);
        }
    }
    for entry in fs::read_dir(root.join("R"))? {
        if entry?.file_name().to_string_lossy().starts_with("sysdata") {
            return Ok(true);
        }
    }
    let help = root.join("man");
    Ok(help.is_dir() && has_dynamic_help(&help)?)
}

fn has_dynamic_help(directory: &Path) -> io::Result<bool> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        let dynamic = if entry.file_type()?.is_dir() {
            has_dynamic_help(&path)?
        } else {
            let page = fs::read(path)?;
            ["Sexpr", "newcommand"]
                .iter()
                .any(|macro_name| contains(&page, macro_name.as_bytes()))
        };
        if dynamic {
            return Ok(true);
        }
    }
    Ok(false)
}

fn contains(text: &[u8], part: &[u8]) -> bool {
    text.windows(part.len()).any(|window| window == part)
}

fn evaluates_a_call(namespace: &[u8]) -> bool {
    let Some(code) = without_strings_and_comments(&String::from_utf8_lossy(namespace)) else {
        return true;
    };
    let is_word = |character: char| character.is_alphanumeric() || "._".contains(character);
    let is_plain = |character: char| {
        is_word(character) || character.is_whitespace() || ",;=()".contains(character)
    };
    if !code.chars().all(is_plain) || code.split(|c: char| !is_word(c)).any(|word| word == "if") {
        return true;
    }
    let mut inside = false;
    for bracket in code.chars().filter(|character| "()".contains(*character)) {
        if (bracket == '(') == inside {
            return true;
        }
        inside = !inside;
    }
    inside
}

fn without_strings_and_comments(source: &str) -> Option<String> {
    let mut code = String::new();
    let mut characters = source.chars();
    while let Some(character) = characters.next() {
        match character {
            '#' => {
                characters.by_ref().find(|character| *character == '\n');
                code.push('\n');
            }
            '"' | '\'' | '`' => {
                let is_raw_string = code.ends_with(['r', 'R']);
                if is_raw_string {
                    return None;
                }
                loop {
                    match characters.next()? {
                        '\\' => {
                            characters.next()?;
                        }
                        end if end == character => break,
                        _ => {}
                    }
                }
                code.push('_');
            }
            _ => code.push(character),
        }
    }
    Some(code)
}

#[cfg(test)]
#[path = "../../tests/unit/source/own_code.rs"]
mod tests;
