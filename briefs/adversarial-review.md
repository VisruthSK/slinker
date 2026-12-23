# Adversarial review of successful builds

Find an admitted program whose generated package behaves differently from its
installed original within the [supported profile](../docs/semantics.md). Review
current main independently of the inference proposals. Use [the previous review](../fixes.md)
as a source of counterexamples after checking current behavior. Its findings describe
an older revision.

## Method

Record the commit, target R, source and dependency versions, selections and any
declarations or native audits. Use a freshly built CLI. Keep the review read-only
apart from disposable reproducers and the findings report.

1. Install the original in isolation. Establish its behavior before examining the
   generated result. Capture values, attributes, errors, warnings and observable
   effects relevant to the claim.
2. Build once. If blocked, record the actual diagnostic. A conservative rejection
   belongs in the [inference findings](inference-findings.md). An unexpected late failure
   or partial publication is a separate construction finding.
3. Install the same generated artifact in clean libraries with the Linked dependency
   absent, installed and already loaded. Verify each state inside the observing R
   process. Match the original's load order where applicable.
4. Minimize any difference. Vary one condition to distinguish competing explanations.
   Trace the first invalid assumption through inspection, analysis, finalization,
   preflight and execution. Separate an observed divergence from a suspected cause.

## Open finding: rewritten calls are visible

A Linked function that calls `dep2::bad(x)` is rewritten to look `bad` up in the private
runtime. The value is the same, but R shows the rewritten call. `conditionCall()` on an
error, the `Error in ...` line and `deparse(body(f))` all contain
`(base::getExportedValue(base::asNamespace("root")[[".slinker_runtime"]]...))(x)`
instead of `dep2::bad(x)`. The author needs to decide whether to document this as an
exception, generate a call that reads like the original, or block code that inspects calls.

## Other probes

- Challenge caller completeness with escapes, promises, lexical fallback, mutation,
  indirect calls, S3 dispatch and callbacks. Try to invalidate specialization or
  pruning after another caller becomes reachable.
- Observe load order, repeated hooks, registration timing, Root support bindings,
  namespace reflection, imports and optional availability. Distinguish documented
  registry exceptions from effects that slinker promises to preserve.
- Compare shared private environments, closure enclosures, payload aliases, lazy
  datasets, resources and native symbol selection. Keep all declared contracts true.
- Recheck a sensitive case with different thread counts and cache states. Look for
  missing obligations, changed acceptance or different generated behavior.

## Report

Lead with reproduced successful-build divergences. Give each a minimal package or
script, exact command, original and generated observations, affected installation
states, violated invariant and a discriminating regression test. Identify the
semantic owner and any design decision required before repair.

List unresolved hypotheses, expected blockers, documented exceptions and areas
that could not be tested separately. Report negative results with their scope.
Do not change the supported profile, fix production code or weaken a test during review.
