# CRAN coverage farm and website

## Question

Of the unmodified CRAN packages that work in one fixed environment, how many can
slinker turn into dependency-reduced packages that still build, install and pass
the same checks with the Linked dependencies removed?

The farm measures that outcome. The coverage website exposes the evidence. A separate
package repository can later distribute verified artifacts. The [0.1.0 demonstration](release-example.md)
can use an author-controlled example long before a whole-CRAN run exists.

## First reproducible run

Use the current R release on Linux x86_64. Pin the exact R version, container digest,
system dependencies, package repository snapshot, slinker commit, schema and build
policy for a run. Keep the original source archive and digest. Record actual dependency
identities, library order, selections, native summaries and check settings.

Begin with a named sample. Include a successful linking case, a known blocker and
a baseline failure to exercise reporting. If an authored control is needed, label
it separately. Never apply a source patch or add a declaration and count that result
as an unmodified CRAN package. Publish the selection rule and sample size.

Use the [0.1.0 differential testing brief](differential-testing.md) for comparing
the original suites and minimizing discrepancies. Reuse provisioning and original-package checks from the
[CRAN harness](../crates/slinker-cli/tests/suite/cran_packages.rs). Its current cases expect
blocked builds and some have no original checks. They cannot establish a successful
reconstruction. Keep those regressions intact while adding positive comparisons.

## One package, one generated artifact

1. Provision the frozen dependencies once. Use isolated libraries and fresh R processes
   for each observation. Record missing prerequisites separately from test failures.
2. Build, install and check the original source. Save the test and example inventory,
   outcomes, warnings, notes and logs. A failed baseline cannot establish a linker
   regression. A worker interruption leaves the observation incomplete.
3. Run `slinker build` on the same unpacked source with the recorded policy and
   `--json`. Distinguish `built`, `blocked` and `error`. Save grouped blockers and
   reaching sites. A separate `analyze --json` run can supply explanation data under
   the same inputs. Neither analysis nor a successful preflight establishes a build.
4. Build the generated source archive once and record its digest. Install it with
   External requirements present and Linked packages absent from every visible library,
   including test helpers and site libraries. Verify absence from inside the test
   process. Record any test-only dependency that makes this comparison impossible.
5. Run the corresponding checks and original tests. Compare structured outcomes,
   examples and deterministic output. Detect missing tests, new skips and new failures.
   Preserve equivalent baseline warnings separately from newly introduced ones.
   An exit code alone cannot establish equivalent coverage.
6. Exercise the same artifact with the Linked packages installed but initially unloaded,
   then preloaded before the Root in the process running the tests. Compare against
   the corresponding original sessions. Publish each state separately. A missing
   state cannot substantiate an installation-independence claim.

Do not weaken a package's checks to make the generated result pass. A successful
comparison establishes the observed behavior for this profile. It cannot prove every
semantic use of the package.

## Counting and diagnosis

The proposed headline is the number of baseline-eligible packages with a verified
dependency reduction and passing absent-state comparison divided by all baseline
passes in the same cohort. Show both counts. Identify baseline passes still awaiting
verification. Report packages with no reduction separately. Show the stricter
three-state result alongside the headline and surface any contradictory results.

Keep the stages distinguishable on the site:

| Observation | What the reader needs |
| --- | --- |
| Population | Snapshot size, selected, attempted, incomplete, baseline failed and baseline passed |
| Linker | Built, blocked by a supported-profile rule, internal error or infrastructure failure |
| Artifact | Dependency change, archive build, install, checks and comparison by library state |
| Diagnosis | Exact blocker codes and owners, new failures, missing checks and reproduction inputs |

Count distinct packages per blocker code. Show overlaps and packages with only one
blocker category. Eliminating one diagnostic may expose another. Do not label counts
as guaranteed coverage gains. A sample rate describes that sample. A rolling mixture
of revisions cannot be presented as a single-commit CRAN measurement.

## Results and site

Start with immutable per-package JSON in a static results repository or object store.
Store logs and artifacts separately by digest. Aggregate summary JSON, historical
series and static pages from the records. The following are data requirements for
the author to review before settling a wire format.

- **Inputs** include package name, version, source digest, environment, policy,
  dependency identities, check profile, slinker revision and attempt identity.
- **Baseline and verification** include each stage's outcome, tests, examples,
  skips, errors, warnings, notes, comparison evidence and reasons for missing data.
- **Linking** includes package roles, retained binding and closure counts when
  available, blockers, generated archive digest and size. Identify which command
  produced each measurement. The current build response contains no graph.
- **References** point to logs, optional explanation data, reproduction inputs and
  a download only when publication is permitted.

The homepage shows the environment, date, evaluated population, numerator and
denominator, failures and coverage history. Let readers filter by outcome or blocker
and open the affected packages. Package pages compare original dependencies with
Linked and remaining External packages, show the exact test states and expose the
underlying logs. Show cold and warm analysis timings only when measured separately.
The author supplies website prose. Agents build the data pipeline and components.

## Scheduling and reuse

Use a scheduled or manually dispatched GitHub Actions workflow to read the CRAN
index, compare stored inputs and batch work into shards. Prioritize new versions,
interrupted jobs, affected packages and stale observations. A worker starts from
the canonical image and uploads a result for every attempted package. Reconcile
the expected shard inventory before aggregation so failed jobs cannot disappear.

Keep source downloads, installed dependency libraries and slinker's existing
analysis cache separate. Keys must account for the actual inputs. A source version
alone cannot establish reuse. A future query cache is outside the initial design.
Run performance measurements separately and sequentially under the repository's
benchmark rules. Correctness comparisons must survive changes in cache state.

Package builds and tests run third-party code. Separate execution from publishing
credentials. Treat worker reports, archive contents and log text as untrusted inputs
to the aggregator and website.

## Distribution

Only publish the exact verified archive after author approval of distribution policy.
Preserve upstream identity and source digest, slinker revision, target profile,
Linked and External identities and input or program fingerprint where available.
Shipping license files does not itself decide redistribution eligibility.

Start with downloadable source archives. A static CRAN-style repository with
`src/contrib/PACKAGES` and compressed indexes or a dedicated R-universe can follow.
Keep package hosting independent of measurement. A failed or withheld publication
must leave the test evidence intact.

## Delivery and decisions

1. Prove one pinned worker can reproduce the baseline and all three generated states.
2. Add change detection, sharded workers, immutable results and a static dashboard.
   Verify counts against the package records, including one interrupted shard.
3. Add verified artifact downloads, then repository distribution. Expand to rolling
   CRAN rebuilds, finer invalidation, other platforms, binaries and reverse-dependency
   weighting only after the first comparison is reproducible.

Before implementation, ask the author to settle the dependency policy, treatment of
packages without runnable tests, comparison tolerances, publication criteria and
result format. Keep distinct policies in distinct cohorts.
