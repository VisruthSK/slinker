# Architecture and correctness brief

Use this to review a proposed change against the [roadmap](../roadmap.md).
[Internals](../docs/internals.md) and [build semantics](../docs/semantics.md) describe
the implementation. The author decides changes to this model.

The product is an R source package. A consumer installs it with ordinary R tooling.
Running it requires the target R and retained External dependencies. It must work
without slinker, the inspection worker or the original Linked installations.

## Who decides what

| Boundary | Responsibility | Evidence to inspect |
| --- | --- | --- |
| Source session | Freeze source, target R, ordered libraries, selections and native summaries. Stage the Root afresh on a disposable copy. | [Session API](../docs/usage.md#library), [source ownership tests](../crates/slinker-cli/tests/source_ownership.rs) |
| Package store and worker | Observe exact installed images on demand. Freeze presence and absence. Keep worker-local identities inside one inspection epoch. | [Store](../crates/slinker-core/src/package/store.rs), [inspection](../crates/slinker-r-worker/src/scan.rs) |
| Analysis | Derive retention, scopes, calls, activation, dispatch, resource use and relocation obligations. Use Oak facts, target-R observations and explicit declarations. Block unresolved behavior. | [Analysis](../crates/slinker-core/src/analysis/), [declarations](../docs/declarations.md) |
| Finalization | Settle uses against final roles and activation order. Construct the semantic program. Keep explanation evidence separate. | [Finalization](../crates/slinker-core/src/analysis/finalize.rs), [IR](../crates/slinker-core/src/ir/mod.rs) |
| Preflight | Only `PureRStatic::check` can produce a `BuildableProgram`. Validate planned code edits, generated metadata, payloads, resources and paths before publication. | [Rewrite tests](../crates/slinker-cli/tests/harp_runtime.rs) |
| Writer | Execute the checked construction. No worker, installed package lookup, provenance or source configuration can supply missing decisions. Publish atomically. | [Materialization tests](../crates/slinker-cli/tests/build_materializer.rs) |
| Target R | Execute bootstrap and retained hooks, then own ordinary calls, promises, local environments and runtime allocations. | Compare installed original and generated packages in independent sessions. |

Analysis can produce an [explanation DAG](r-explanations.md) even when a build would
block. Recording explanations must never change what is reached or what gets built.

## From source to source

The selected R's `R CMD build` determines snapshot contents. Staging installs a copy
in a private library ahead of the ordered dependency libraries. Installation can
execute package code. Inspection workers must not replay hooks to discover state.
Separate the installed result of top-level initialization from the runtime effects
of `.onLoad`. Reconstructing the former must not run configure or an original
initializer a second time.

The [build command](../docs/usage.md#build) normally produces a sibling
`<Package>-slinked` directory. Inspect the generated DESCRIPTION, NAMESPACE, R
definitions, bootstrap and `inst/slinker` resources together. A Linked dependency
can introduce an External requirement even if the Root never names that External
package directly. For example, when Linked B imports External E with a lower bound,
the generated Root must carry that bound alongside any tighter compatible requirement.
Explicitly selecting an optional External package promotes its requirement into
Imports. Installation alone cannot justify selecting it.

## Identity and construction

- A package location tells us where to inspect. An identity describes the exact image.
  A package ID indexes the invocation. Do not interchange them. Cached observations
  must describe the same inputs as a fresh inspection.
- The Root retains every binding and ordinary package identity. A Linked namespace
  retains demanded values, complete export and import name sets, and failing stubs
  for removed bindings. External packages resolve normally under the checked intersection
  of their retained requirements. Their runtime contract need not pin the build image.
- Preserve imported binding order, re-exports, closure enclosures and private environment
  parents. A reference to an installed binding and a copy of its current value can behave
  differently. Exercise lazy and shared state in the original before testing the output.
- R serialization carries retained object graphs in namespace bundles. Preserve aliases,
  cycles and attributes within a bundle. Block cross-bundle sharing that would split a
  reference. Check actual namespace resolution on restoration, including the possibility
  of silent fallback to the global environment. Keep payload preparation isolated from
  subsequent inspection.
- Keep dynamic analysis state, worker addresses and hypothetical runtime allocations
  out of construction. Each accepted use needs a preserved operation, a checked
  relocation or an explicit declaration that establishes the missing fact.

## Two separate questions about code

1. **Ingestion.** Does the syntax used for analysis faithfully represent the installed
   function? Compare formals and bodies with target R, including attributes on nested
   constants. Investigate `Reparsed::BodyDiffers` separately from a defaults mismatch.
   Successful parsing alone cannot answer this question.
2. **Emission.** Does the resulting language object differ only at approved sites?
   Verify each edit against the intended expression and preserve untouched structure,
   function attributes, aliasing and enclosure. Include a parseable wrong rewrite as
   a negative control.

The second check cannot recover information lost during the first. Before changing
source emission or object restoration, demonstrate the failure end to end and bring
the author the tradeoffs for readable source, payload identity and bootstrap ordering.

## Load and execution

1. R processes the generated Root's normal imports and definitions. Pre-bootstrap
   code must not require a private namespace. Generated NAMESPACE never imports Linked
   packages. Separate registrations by when their generic and method become available.
2. Bootstrap activates private namespaces in the checked order. Temporary registry
   keys use `<Root>:<Linked>` while the namespaces report their original names. The
   ordinary package may coexist. Remove temporary keys before the original Root hook
   and on failure.
3. Restore the checked imports, payloads, lazy data, native components and registrations
   at their planned boundaries. Execute retained lifecycle effects exactly once. A
   DESCRIPTION dependency alone does not establish an eager import. Observable delayed
   effects remain blocked without a sound activation plan.
   Preserve the original package name. A private namespace cannot supply an ordinary
   installation directory for observable `libname` use. Lowering that use to retained
   resources remains a separate coverage question.
4. Run the original Root hook so recursion reaches that hook without rerunning bootstrap.
   Verify the Root cannot observe unintended generated support through admitted operations.

For native calls preserve the interface, symbol identity, argument checks and audited
callback obligations. For S3 preserve both lexical dispatch and registrations. Consult
the [documented exceptions](../docs/semantics.md#residual-divergences) when testing
shared registries and serialization. Extending those exceptions requires an author decision.

## Analysis invariants

Abort if a frozen image changes. Invocation and escape tracking may consult known
packages but must not discover new ones. S3 narrowing and default specialization
share settled caller coverage. An escape or unclassified use keeps coverage open.
Discharge namespace and resource obligations independently of discovery order and
cache state. Generated code must resolve base functions independently of Root bindings.

## Worker traps

- Stage the Root library first, followed by explicit `--lib` paths or the target's
  normal library paths, including its user library.
- Installation can execute top-level code. Inspection must not run lifecycle hooks.
  R processes exports after `.onLoad`.
- R serializes namespace environments by spec name and bypasses the reference hook.
- On Windows, use `-f` for multiline R scripts. R's C runtime may miss environment
  changes made by Rust after startup.

## Behavioral evidence for a change

| Case | Independent comparison |
| --- | --- |
| Root alone | Install both sources. Compare exported behavior, metadata, namespace observations and hook execution. |
| Root importing a Linked dependency | Use a closure over private mutable state and a hook with an observable initialization count. Compare the same artifact with the dependency absent, installed and loaded. |
| Mixed Linked and External dependencies | Inspect generated DESCRIPTION and NAMESPACE, resolve an External binding, and check incompatible requirements block. |
| Unsupported behavior | Require a specific analysis or preflight blocker. Ensure no partial output appears and an existing complete output survives. |
| Different execution schedules | Compare program, provenance and blockers across thread counts and cache states. |

Start with existing fixtures, including praise and pkgconfig. Extend them where a
specific behavior lacks coverage. Keep original package execution independent of the
construction decisions being tested.
