# R worker instructions

The R worker observes or performs operations whose semantics belong to the target R runtime.

It does not own linker policy.

Semantic decisions that analysis can make must be represented explicitly in typed Rust state or IR before reaching the worker or materializer.

Do not move linker decisions into R merely because R makes them easier to implement.

Do not replace behavior whose authority is the target R runtime with a Rust approximation.

Before changing R discovery, worker startup, installed-package inspection, namespace behavior, serialization, lazy loading, native loading, or Windows-specific execution, read the [worker traps](../../briefs/model.md#worker-traps).

Where possible, make inspection-epoch ownership explicit in Rust types or APIs so labels cannot accidentally escape their valid lifetime.

Do not derive installed-image semantics solely from `DESCRIPTION` when effective installed metadata or the target R runtime is authoritative.

When optimizing Rust/R interaction, measure boundary crossings separately from work performed on either side.

Prefer removing redundant round trips or batching equivalent queries over reproducing R semantics in Rust.
