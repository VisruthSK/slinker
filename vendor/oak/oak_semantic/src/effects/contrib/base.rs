mod bquote;
mod c;
mod library;
mod substitute;

use bquote::BquoteHandler;
use c::CHandler;
use library::LibraryHandler;
use substitute::SubstituteHandler;

use crate::effects::Argument;
use crate::effects::ArgumentEffect;
use crate::effects::ArgumentsAnnotation;
use crate::effects::DataMask;
use crate::effects::EffectHandler;
use crate::effects::ResolvedArgumentEffects;
use crate::effects::contrib::assign;
use crate::effects::contrib::nse;
use crate::effects::contrib::quoted;
use crate::effects::contrib::source;
use crate::effects::contrib::Entry;
use crate::effects::EffectsHandlers;
use crate::effects::FunctionHandlers;
use crate::semantic_index::EvalEnv::Current;
use crate::semantic_index::EvalEnv::Nested;
use crate::semantic_index::EvalTiming::Eager;
use crate::semantic_index::EvalTiming::Lazy;

pub(crate) static ENTRIES: &[Entry] = &[
    // base NSE
    nse!("evalq", ("expr", Current, Eager)),
    // `on.exit()` evaluates its captured `expr` in the function frame when it
    // exits, so its effect is lazy in the current scope.
    nse!("on.exit", ("expr", Current, Lazy)),
    nse!("local", ("expr", Nested, Eager)),
    masking_entry("with", Some(&EVALUATED_WITH_DATA), &["data", "expr"], "data"),
    masking_entry("with.default", Some(&EVALUATED_WITH_DATA), &["data", "expr"], "data"),
    masking_entry("within", Some(&EVALUATED_WITH_DATA), &["data", "expr"], "data"),
    masking_entry("within.data.frame", Some(&EVALUATED_WITH_DATA), &["data", "expr"], "data"),
    masking_entry("subset", None, &["x"], "x"),
    masking_entry("transform", None, &["_data"], "_data"),
    // base quote
    quoted!("quote", "expr"),
    // `bquote` quotes `expr` too, but its `.()` holes escape to evaluation, so
    // it needs a handler rather than a static per-argument effect.
    Entry {
        function: "bquote",
        handlers: FunctionHandlers::with_effects(EffectsHandlers {
            arguments: Some(&BquoteHandler),
            ..EffectsHandlers::EMPTY
        }),
    },
    // `substitute` quotes `expr` too, but replaces the symbols its environment
    // binds, so it needs a handler that queries the scope rather than a static
    // per-argument effect.
    Entry {
        function: "substitute",
        handlers: FunctionHandlers::with_effects(EffectsHandlers {
            arguments: Some(&SubstituteHandler),
            ..EffectsHandlers::EMPTY
        }),
    },
    // base attach. `library`/`require` share `LibraryHandler` (below).
    attach_entry("library"),
    attach_entry("require"),
    // base source
    source!("source", ["file", "local"], "file"),
    // base assign
    assign!(
        "assign",
        ["x", "value", "pos", "envir", "inherits", "immediate"],
        "x",
        "value",
        ["pos", "envir"]
    ),
    assign!(
        "delayedAssign",
        ["x", "value", "eval.env", "assign.env"],
        "x",
        "value",
        ["assign.env"]
    ),
    Entry {
        function: "c",
        handlers: FunctionHandlers::with_value(&CHandler),
    },
    ending_entry("stop"),
    ending_entry("return"),
    ending_entry("q"),
    ending_entry("quit"),
];

/// Build the attach [`Entry`] for a base function served by [`LibraryHandler`].
const fn attach_entry(function: &'static str) -> Entry {
    Entry {
        function,
        handlers: FunctionHandlers::with_effects(EffectsHandlers {
            attach: Some(&LibraryHandler),
            ..EffectsHandlers::EMPTY
        }),
    }
}

/// Build the [`Entry`] for a base function that never returns to its caller.
const fn ending_entry(function: &'static str) -> Entry {
    Entry {
        function,
        handlers: FunctionHandlers::with_effects(EffectsHandlers {
            ends_path: true,
            ..EffectsHandlers::EMPTY
        }),
    }
}

static EVALUATED_WITH_DATA: ArgumentsAnnotation = ArgumentsAnnotation {
    formals: &["data", "expr"],
    arguments: &[Argument {
        name: "expr",
        effect: ArgumentEffect::EvalQ {
            env: Nested,
            timing: Eager,
        },
    }],
};

/// Build the [`Entry`] for a base function that looks names up in its `data`
/// argument first.
const fn masking_entry(
    function: &'static str,
    arguments: Option<&'static dyn EffectHandler<Output = ResolvedArgumentEffects>>,
    formals: &'static [&'static str],
    data: &'static str,
) -> Entry {
    Entry {
        function,
        handlers: FunctionHandlers::with_effects(EffectsHandlers {
            arguments,
            data_mask: Some(DataMask { formals, data }),
            ..EffectsHandlers::EMPTY
        }),
    }
}
