# Faster development loop

`cargo dev` covers the commands. What is slow now is building after an edit. Measured on
Windows with another build running, so treat differences under a few seconds as noise:

| After one edit to `slinker-core` | Time |
| --- | --- |
| Rebuild `slinker` with all features | 12 to 28 s |
| Rebuild the tests after that | 22 to 24 s |
| Run the 16 `soundness` tests | 49 s |

Tried, and no better: line-tables-only debug info, `rust-lld`, and building slinker
unoptimized for tests with optimized dependencies. The last one rebuilt the tests in 35 to
43 s and ran them no faster.

**Share one build between tests and `cargo dev`.** They use different profiles, so an edit
compiles slinker twice. The setup left to compare is `opt-level = 1` for slinker and 2 for
its dependencies, in both profiles. Keep the current one unless it is clearly faster.

**Build the integration tests as one program per crate.** Pull request 103 moves them into
`tests/suite/`, so an edit links two or three test programs instead of fifteen. Before
merging it, confirm that no test was lost and that rebuilds are faster. Test files added
since then have to move too.
