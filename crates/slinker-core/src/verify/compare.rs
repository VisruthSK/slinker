use super::VerifyError;
use super::suite::{Evidence, Exclusion, Expectation, ScriptRun, State};
use serde::Serialize;
use std::fmt;

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Difference {
    pub script: String,
    pub file: Option<String>,
    pub test: Option<String>,
    pub original: String,
    pub generated: String,
}

impl Difference {
    pub(super) fn place(&self) -> String {
        match (&self.file, &self.test) {
            (Some(file), Some(test)) => format!("{file}, test `{test}`"),
            _ => self.script.clone(),
        }
    }
}

impl fmt::Display for Difference {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{}\n  original:  {}\n  generated: {}",
            self.place(),
            self.original,
            self.generated
        )
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct Compared {
    pub(super) compared: usize,
    pub(super) skipped: usize,
}

pub(super) fn require_passing(state: State, runs: &[ScriptRun]) -> Result<(), VerifyError> {
    match runs.iter().find_map(ScriptRun::failure) {
        Some(failure) => Err(VerifyError::OriginalFails { state, failure }),
        None => Ok(()),
    }
}

/// Counts the results a comparison can rest on and fails when there are none.
pub(super) fn require_evidence(
    state: State,
    runs: &[ScriptRun],
    excluded: &[Exclusion],
) -> Result<Compared, VerifyError> {
    let mut compared = 0;
    let mut skipped = 0;
    for run in runs {
        if excluded.iter().any(|each| each.covers_script(&run.script)) {
            continue;
        }
        match &run.evidence {
            Evidence::Expectations(expectations) => {
                if expectations.is_empty() {
                    return Err(VerifyError::NoTests(format!(
                        "`{}` uses testthat but recorded no results",
                        run.script
                    )));
                }
                for expectation in included(expectations, excluded) {
                    if expectation.is_skip() {
                        skipped += 1;
                    } else if run.loaded_package {
                        compared += 1;
                    }
                }
            }
            Evidence::Output { expressions, .. } => {
                compared += usize::from(*expressions > 0 && run.loaded_package);
            }
        }
    }
    if compared == 0 {
        let mut message = format!("no result is left to compare ({skipped} skipped");
        for exclusion in excluded {
            message.push_str(&format!("; {exclusion}"));
        }
        message.push(')');
        return Err(VerifyError::InvalidRun { state, message });
    }
    Ok(Compared { compared, skipped })
}

pub(super) fn first_difference(
    original: &[ScriptRun],
    generated: &[ScriptRun],
    excluded: &[Exclusion],
) -> Option<Difference> {
    original
        .iter()
        .zip(generated)
        .filter(|(run, _)| !excluded.iter().any(|each| each.covers_script(&run.script)))
        .find_map(|(original, generated)| script_difference(original, generated, excluded))
}

fn script_difference(
    original: &ScriptRun,
    generated: &ScriptRun,
    excluded: &[Exclusion],
) -> Option<Difference> {
    let whole = |left: String, right: String| {
        (left != right).then(|| Difference {
            script: original.script.clone(),
            file: None,
            test: None,
            original: left,
            generated: right,
        })
    };
    let mut partial = false;
    match (&original.evidence, &generated.evidence) {
        (Evidence::Expectations(left), Evidence::Expectations(right)) => {
            partial = left
                .iter()
                .chain(right)
                .any(|each| excluded.iter().any(|exclusion| exclusion.covers(each)));
            let mut left = included(left, excluded);
            let mut right = included(right, excluded);
            loop {
                let (expected, actual) = (left.next(), right.next());
                let Some(place) = expected.or(actual) else {
                    break;
                };
                if expected != actual {
                    return Some(Difference {
                        script: original.script.clone(),
                        file: Some(place.file.clone()),
                        test: Some(place.test.clone()),
                        original: described(expected, original),
                        generated: described(actual, generated),
                    });
                }
            }
        }
        (
            Evidence::Output {
                expressions: left_count,
                stdout: left_out,
                stderr: left_err,
            },
            Evidence::Output {
                expressions: right_count,
                stdout: right_out,
                stderr: right_err,
            },
        ) => {
            if let Some(difference) = lines_difference(left_out, right_out)
                .or_else(|| lines_difference(left_err, right_err))
                .and_then(|(left, right)| whole(left, right))
            {
                return Some(difference);
            }
            if left_count != right_count {
                return whole(status(original), status(generated));
            }
        }
        _ => {
            return whole(
                format!("{} {}", kind(original), status(original)),
                format!("{} {}", kind(generated), status(generated)),
            );
        }
    }
    if !partial && original.error != generated.error {
        return whole(status(original), status(generated));
    }
    if original.loaded_package != generated.loaded_package {
        let loaded = |run: &ScriptRun| {
            if run.loaded_package {
                "the package was loaded"
            } else {
                "the package was never loaded"
            }
            .to_owned()
        };
        return whole(loaded(original), loaded(generated));
    }
    None
}

fn included<'a>(
    expectations: &'a [Expectation],
    excluded: &'a [Exclusion],
) -> impl Iterator<Item = &'a Expectation> {
    expectations
        .iter()
        .filter(|each| !excluded.iter().any(|exclusion| exclusion.covers(each)))
}

fn described(expectation: Option<&Expectation>, run: &ScriptRun) -> String {
    expectation.map_or_else(
        || format!("no result; {}", status(run)),
        |Expectation {
             file,
             test,
             kind,
             message,
         }| format!("{kind} in {file}, test `{test}`: {message}"),
    )
}

fn kind(run: &ScriptRun) -> &'static str {
    match run.evidence {
        Evidence::Expectations(_) => "ran testthat;",
        Evidence::Output { .. } => "ran no testthat tests;",
    }
}

fn status(run: &ScriptRun) -> String {
    run.error.as_ref().map_or_else(
        || "the script finished".to_owned(),
        |error| format!("the script failed: {error}"),
    )
}

fn lines_difference(left: &str, right: &str) -> Option<(String, String)> {
    let (mut left, mut right) = (left.lines(), right.lines());
    loop {
        let pair = (left.next(), right.next());
        if pair == (None, None) {
            return None;
        }
        if pair.0 != pair.1 {
            let shown = |line: Option<&str>| {
                line.map_or("no more output".to_owned(), |line| {
                    format!("printed `{line}`")
                })
            };
            return Some((shown(pair.0), shown(pair.1)));
        }
    }
}

#[cfg(test)]
#[path = "../../tests/unit/verify/compare.rs"]
mod tests;
