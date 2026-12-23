# Inference audit across Oak and slinker

Which rejected programs could slinker accept soundly using facts it already has?
Where does the answer require better R analysis in Oak, and where does it require
knowledge of the installed program that only slinker has?

Investigate current main. Deliver findings and options for the author. Keep production
code, the Oak overlay, schemas and acceptance rules unchanged during the audit.
Use disposable fixtures for experiments. No general abstract interpreter, new IR or
declaration syntax has been chosen.

## Ownership

The author is willing to maintain a substantially larger Oak patch set for clean,
reusable R analysis. A language fact should have one implementation. Prefer an existing
Oak query, then a general Oak improvement, over a second syntax walk in slinker.
Keep package selection, installed identities, retention and relocation out of Oak.

For each proposed Oak change, describe an R example independent of slinker, the
question a consumer could ask, what an incomplete answer means, and the smallest
positive and negative tests. Explain how the change would fit the
[vendored patches](../vendor/oak/patches/) and survive regeneration. Never file
upstream issues. Leave patch
design and implementation for the author's decision.

## Trace the facts

1. Inventory the pinned [Oak semantic APIs](../vendor/oak/oak_semantic/src/) and
   local patches for scopes, reaching definitions, fallthrough, evaluation, calls,
   argument binding and value origins. Include relevant queries slinker never calls.
2. Follow each fact through [Oak integration](../crates/slinker-core/src/syntax/oak/),
   [parsed facts](../crates/slinker-core/src/syntax/facts.rs) and the
   [analysis consumers](../crates/slinker-core/src/analysis/). Identify duplicate
   reasoning, discarded alternatives, lost completeness and facts recovered later.
   Check whether cached parses preserve every dependency a proposed proof would use.
3. Trace how slinker adds installed bindings, imports, private enclosures, target-R
   observations and invocation coverage. Identify where a new caller, a mutation or
   an escape can invalidate a tentative conclusion. Check the final consumer sees
   the settled answer independently of discovery order.
4. At each blocker, identify the exact unsatisfied obligation. Distinguish an existing
   fact the consumer ignores, information lost in translation, missing language
   analysis, missing installed-program evidence and genuinely open runtime inputs.
   Knowing the target may still leave evaluation or relocation unproved.

Record the producer, representation, consumer, file and symbol for each finding.
Show where a proposed change would let us delete redundant logic. A compact
representation is only a problem if a consumer needs something it discards.

## Start with three experiments

### Local origins

Trace [ValueOrigins](../vendor/oak/oak_semantic/src/value_origins.rs) through
`only_closures` and `CallArgument::is_local_closure`. Compare a local closure,
an alias, two alternative definitions, a branch with lexical fallback, a formal
and an imported function. Record possible expressions and completeness separately.
Test shadowing and rebinding. Determine whether the Boolean loses information needed
for a real decision or another fact already carries it.

### Calls through helpers

Compare a private helper called with two known functions against variants that
return the helper, pass it to an unknown callback or allow recursive calls. Follow
[CallerCoverage](../crates/slinker-core/src/analysis/invocation.rs) into S3 and
default specialization. Explain when a nonempty observed call set is complete.
An unobserved call is never evidence of impossibility.

Check promises explicitly. In R, passing a name and rebinding it before forcing
the argument can change the value. Compare supplied and default arguments, captured
bindings and forwarded dots. State which uncertainty changes the result and which
can safely be ignored for the specific obligation.

### Real computed calls

Reproduce the [CRAN harness](../crates/slinker-cli/tests/cran_packages.rs) cases
for here with rprojroot and a Root using whisker. Start at
`rprojroot:::path` calling `do.call(file.path, components)` and
`whisker:::renderTemplate` calling `do.call(paste, str)`. Verify the installed
versions and bindings. Trace both the blocker in
[calls.rs](../crates/slinker-core/src/analysis/calls.rs) and invocation recording
in `do_call_invocation`. They answer different questions.

Separate the identity of `do.call`, the value of `what`, evaluation of the argument
list and the environment in which resulting code can execute. Contrast ordinary
values with a language object under both values of `quote`. Include a shadowed
callee and a caller-supplied argument list. Report every remaining obstacle even
if callable identity is established. Never special-case these packages.

## Deliverable

- Give the revision, target R, package versions, commands and minimal reproductions.
  Compare target-R behavior with the actual facts and diagnostics. Mark hypotheses
  and unavailable evidence explicitly.
- Provide a table of blocker sites, missing proofs, current owners and candidate
  changes. Include at least one example that must remain blocked for each proposed
  widening and identify any suspected unsound acceptance for immediate review.
- Rank opportunities by demonstrated benefit, soundness risk and maintenance cost.
  Separate local improvements from changes requiring interprocedural reasoning.
  Count affected packages only where measured. Clearing a blocker does not establish
  that a package builds.
- Recommend the smallest next experiment and list decisions for the author. Explain
  what would falsify the recommendation and whether a declaration is still needed.
