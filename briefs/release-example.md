# Demonstrating 0.1.0

Choose a Root with a public function, an internal helper, a small third-party
dependency and its own tests. Publish the source, commands, dependency versions
and before-and-after dependency graphs so an author can repeat the example in CI.

## Author workflow

1. Install a release binary on each advertised platform. Run the original package's
   tests in a clean library and keep the results.
2. Run `slinker analyze .` and use `slinker why` to trace a dependency to a Root function.
   Show a blocker, the [declaration](../docs/declarations.md) the author can justify
   and what changes when that declaration is added. Keep edited examples separate
   from unmodified CRAN results.
3. Run `slinker check .` and `slinker build .`. Inspect the source, DESCRIPTION and
   NAMESPACE. Install the generated package without slinker or the Linked dependency.
4. Use the [verification workflow](differential-testing.md) to compare the original
   suite against the same artifact in all three installation states. Include the
   commands, results and limitations with the example.

## Tree shaking

Analyze the entire Root, including installed state, imports, indirect uses and hooks.
Preserve its bindings. In a Linked dependency, choose a required private helper and
an unused function. Trace the helper to a public entry point. Check the generated
artifact to confirm that it retains the helper and omits the unused implementation.
A removed name may still appear as a failing stub.

Test dispatch and initialization against the original. Compare reported retention
with the actual contents, including serialized payloads. Check that the dependency
can disappear from the runtime library and that External requirements still hold.
Repeat on multiple real packages with unchanged upstream suites.
