# R package for interactive slinker explanations

Help a package author answer two questions from the same analysis:

- Which features of my package bring in this dependency, and through which bindings?
- Why did this particular function survive, and which named helpers led to it?

Support blocked analyses as a first-class use case. A user investigating a blocker
must be able to inspect the evidence without producing an installable package.
This is a proposed client of the current Rust export. The author decides the public
R interface before implementation.

## Input contract

If the author chooses to simplify the explanation schema, inventory the fields
used by this client first. Preserve the evidence needed by `why` and `path`.
Keep schema changes separate from changes to linking semantics.

Generate a fixture with `slinker analyze here --json --output here.json`. Read the
file. With `--output`, stdout contains a receipt. Without it, the DAG goes to stdout.
An analysis with blockers still supplies a valid explanation. Inspect `diagnostics`
even when the command succeeds. Ordinary
errors, build reports and check reports have different shapes. See [CLI output](../docs/usage.md#json-output).

Use [ExplanationDag](../crates/slinker-core/src/analysis/explain.rs) and
[exported evidence types](../crates/slinker-core/src/analysis/export.rs) as the
contract. Rust owns condensation of strongly connected components, attribution,
evidence coalescing, redundant-edge markers and projection through transparent nodes.
Keep the original document and small lookup indexes. Do not implement another
semantic graph analysis in R or JavaScript.

| Data | How the client uses it |
| --- | --- |
| `schema_version`, `root_package`, `target`, `stats` | Validate v1 and show Root identity, target R, platform and graph size. |
| `packages` | Show optional version and image fingerprint, External flag, retained components and bindings, entry bindings, boundary edges and root causes. |
| `members` | Search by semantic ID and kind. Resolve ownership through the package position. |
| `components` | Preserve member groups, cyclic flag, class, visibility, root causes and optional internal evidence. A component can span packages. |
| `roots` | Resolve the member, component and reasons for each cause. A root can represent initialization. |
| `edges` | Use component endpoints, reasons, crossing and redundancy flags. Evidence gives exact member endpoints, reason, detail and optional source owner and range. |
| `projected_edges` | Expand `via` into hidden components and `edge_path` into the original edges and evidence. |
| `diagnostics` | Present kind, owner and message even when the analysis was blocked. |

References are **zero-based array positions within one document**. Components have
no standalone ID field. Validate integer ranges against the appropriate array before
converting to one-based R subscripts. Include references nested in evidence, summaries
and projected paths. Keep positions local to the file. Preserve empty arrays, absent
optional fields and nullable identity or source values.

Reject malformed references, missing required fields and unknown schemas with useful
errors. Do not infer a missing package's identity from a name. The export has no
dedicated target-provided flag or dominator data. Avoid claims about dominance,
exclusive savings or target provenance that the document cannot establish.

## Proposed text interface

```r
x <- read_slink("here.json")
print(x)
deps(x)
why_package(x, "rprojroot")
why(x, "rprojroot::find_root_file")
why(x, "rprojroot::find_root_file", from = "here::i_am")
```

These calls illustrate the proposed interface. Regenerate fixtures before fixing
expectations about which paths exist. Decide with the author whether package lookup
belongs in `why()` or a separate function.

- Return a lightweight `slinker_explanation` object. Print the Root, target, package,
  component, cause and diagnostic counts without dumping the graph.
- Return an ordinary data frame from `deps()`. Include package, version, External
  status, retained counts, entry bindings and causes. Allow inspection of the exact
  entries behind the summary.
- Explain a package by its contributing roots, boundary crossings and entry bindings.
  Show registration and initialization when they account for retention.
- Explain a function with a path through named internal helpers. Use the supplied
  attribution for root filtering. Preserve cycles as groups with inspectable internal
  evidence. Report an ambiguous or missing target explicitly.
- Return useful R values and readable text in CI, terminals and remote shells.
  Reading, printing and querying never launch a browser.

Keep hard R dependencies to `cli` and `jsonlite` plus standard R facilities. Use base
file and path operations and `utils::browseURL()`. Avoid Shiny, htmlwidgets, htmltools,
graph libraries and data manipulation frameworks.

## Offline browser viewer

Proposed entry points are `view(x)`, `view_package(x, package)` and
`view_function(x, target, from = NULL)`. Keep raw inspection available in every view.

**Package view.** Start with packages and the transitions between them. Select a
crossing to see contributing roots, boundary functions, entry bindings, retained
counts and exact reasons. Keep individual function nodes in the function view.

**Function view.** Lay out the component DAG left to right. Keep named helpers,
user-facing roots, lifecycle, native and S3 registration causes visible. Emphasize
package boundaries through styling. Use the exported projections to hide anonymous
closures and private bookkeeping while retaining a way to inspect every hidden step.

**Evidence.** Selecting an edge reveals all reasons, evidence entries, member
endpoints, source ranges when supplied and the path through hidden components.
Keep the original enum next to its display label. A lexical reference alone does
not establish a call. Distinguish an absent source range from a zero offset.

**Navigation.** Search package, binding, full member ID and node kind. Focus a
result, filter by contributing root, inspect descendants or cross a package boundary.
Make any folding of large registration families, path limits or hiding of redundant
edges reversible. The raw view must recover the full graph without reparsing.

Use vendored Cytoscape.js with cytoscape-dagre and its required layout dependencies.
Pin versions and record upstream URLs, filenames and licenses under
`inst/viewer/vendor/`. Keep the application HTML, CSS and JavaScript in
`inst/viewer/`. Generate a temporary standalone directory with the viewer assets
and serialized data. Verify local loading from `file://` without a CDN, Node, web
server or network. If a sibling JSON fetch fails under browser file restrictions,
test a separate safely serialized data script. Treat labels and diagnostics as text.

## Acceptance

1. Exercise Rust-generated documents for praise, pkgconfig, evaluate and here.
   Record the actual outcome of each fixture. Include a blocked graph and a successful
   one. Use small synthetic documents for malformed input and unusual edge cases.
2. Compare summaries, entry bindings, named paths, attribution and projected evidence
   directly with the Rust document. Check zero and last valid indexes, out-of-range
   references, cycles, repeated evidence and unknown schema versions.
3. Test text output and returned values in noninteractive R with no browser available.
4. Open the generated viewer offline, including on Windows with spaces and Unicode
   in paths. Exercise search, root filtering, package crossings, hidden closure paths,
   raw mode and exact evidence. Check quoting and unusual binding names.
5. Verify the dependency budget, vendored licenses and absence of network requests.
   Keep any future impact ranking separate until Rust supplies the necessary evidence.
