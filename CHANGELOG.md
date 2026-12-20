# Changelog

All notable changes to `dbtl` are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project
adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.7.8] - 2026-12-20

### Security

- Update `lru` to 0.18.2 (RUSTSEC-2026-0253) and `rustix` to 1.1.6
  (RUSTSEC-2026-0486) in the lockfile the release binaries are built from.

## [0.7.7] - 2026-12-20

### Added

- The GitHub Action now verifies the build provenance of the release
  archive it downloads (`gh attestation verify`) before unpacking it, on
  top of the SHA-256 check. A failed verification fails the step. Runners
  without `gh` skip the check with a notice. The new `verify-attestation`
  input turns the check off; releases before v0.6.0 have no attestation and
  need it off.

### Fixed

- Loading a `manifest.json` larger than 2 GiB now fails with an error that
  names the file's size and the limit, instead of reading it whole into
  memory. Real manifests, even for very large projects, stay well under
  the limit.
- The TUI exports (`e` for the lineage, `e` in the `D` modal for the PR
  impact report) no longer overwrite an existing file: a taken name gets
  a `-1`, `-2`, … suffix before the extension, and the toast names the
  file actually written.
- `lint --fix` now writes each file through a temp file with an
  unpredictable name that it creates exclusively, so a file or symlink
  already sitting at the temp name is never overwritten or followed. A
  model file that is itself a symlink is left unchanged and its edits are
  listed as refused, instead of the link being replaced by a regular file.
  So is a model file whose directory resolves outside the project through
  a symlinked parent directory; linked directories inside the project
  still work. The file is checked again right before the rename, after
  the temp file is written, so an edit saved meanwhile is kept.

## [0.7.6] - 2026-12-12

### Fixed

- Updated the `serde`, `serde_core`, and `serde_derive` dependencies from
  1.0.229 to 1.0.230 after 1.0.229 was yanked from crates.io, restoring
  the Security workflow's advisories check.

## [0.7.5] - 2026-11-17

### Added

- SQL analysis now evaluates provable control flow inside a root-project
  `{{ macro(…) }}` it expands: `{% set %}` bindings, `{% if %}`/`{% elif %}`/`{% else %}`
  arms, `{% for %}` loops (including `for … if` filters and the `{% else %}` arm
  an empty loop takes), `loop.*` metadata, `range()`, `| join`, `| length`,
  membership and `is` tests, and nested expandable project macros. A macro like
  `where s.code in {{ status_codes() }}` now parses as the tuple dbt writes, so
  `unused_cte` and the other SQL rules judge it instead of withholding, and a
  model whose whole statement is such a call parses instead of reporting
  `Jinja generates the query`. Anything the arguments cannot decide — a `ref()`
  relation used as a value, a `var()`, an unsupported tag, a recursive call,
  a package macro, or a call spelling the template or Python parser rejects
  (a spaced `-`/`+`, a positional after a keyword) — keeps the existing
  placeholder render and withholding.

## [0.7.4] - 2026-11-17

### Added

- `dbtl lint` and `dbtl check --lint` now name the (model, rule) pairs a
  replaced `{{ }}` tag withheld — the `N models had SQL findings withheld
  next to {{…}} tags: name (rule, …)` line in the text and concise
  summaries, and `summary.withheld` (`{count, names, rules}`) in JSON.
  The pairs are informational only — never findings, so they never gate,
  never count toward `--fail-on`, and never enter a baseline — and they
  follow `--rules`, `--select`, `meta.dbtl.ignore`, and `exclude:` the
  same way the findings they stood in for do. A help line points at
  `dbt compile` + `target/manifest.json` for the definitive call.
- SQL analysis now expands a root-project `{{ macro(…) }}` call whose body is provable — literal text, bound parameters, `ref()`/`source()` calls, and nested project macros — before parsing, so a `{{ join_on('c', 'a.id') }}` reads its CTE and a model whose whole statement is such a call parses instead of skipping the SQL rules. Calls the body can't prove (control flow, package or builtin callees, an argument dbt's call rules reject) keep the positional placeholder render.

### Fixed

- Unchanged project macros no longer appear as `macro:<name>` changes in a manifest↔source `--diff` — source mode stores the same complete `{% macro %}…{% endmacro %}` definition dbt records, and a cross-mode diff compares only those root-project definitions rather than every `macro.*` record a manifest registers.
- `dbtl lint` no longer drops a model's entire absence-based findings
  when a `{{ }}` renders to whitespace or `(NULL)`. Each candidate is
  now withheld only when a replaced tag could invalidate it: `unused_cte`
  reports a CTE the tag can't read (`a.id IN {{ codes() }}` no longer
  hides an unrelated unread CTE), `cartesian_join` yields only to a
  clause-boundary tag in the same SELECT after the joined relation, and
  `order_by_without_limit` only to one positioned after the outer
  `ORDER BY`. `unknown_column_reference` still withholds model-wide,
  and `--fix` still refuses edits on marked models.

## [0.7.3] - 2026-11-16

### Changed

- A model whose SQL statement body a `{{ }}` macro generates — a
  whole-model `{{ pkg.macro() }}`, a macro supplying a whole `( … )`
  subquery, or a macro writing the final `SELECT` after a written
  `with` — now reports its own skip reason, `Jinja generates the query
  ({{…}} at L:C)`, instead of an ordinary `parse error`, and
  `unparsable_sql` findings carry per-reason help: generated bodies are
  told to compile (`dbt compile` → `compiled_code` or the
  `target/compiled/` files source mode reads), plain parse errors keep
  the fix-your-Jinja advice. `ref()`/`source()`/`this`-only bodies and
  ordinary syntax errors still report `parse error`.
- The `unparsed_models` summary tally (count, names, reasons — and the
  text summary's `N models skipped SQL rules` line) now excludes models
  whose `enabled` value source mode could not evaluate, matching the
  unprovable-finding drop those models already got. A run that used to
  count such a model reports one fewer skipped model.

### Fixed

- `--source` no longer links a two-argument `ref('pkg', 'name')` to a
  same-named root model: the call resolves to the installed package's
  member like real dbt, makes no edge in the root-only graph, and marks
  the caller as possibly having an unshown parent — so `root_models`
  stays quiet and `unused_models` no longer spares the root model it
  falsely consumed.
- Source mode no longer treats `config()` calls inside `{% if %}`/`{% elif %}`/`{% else %}` arms as unconditional. A provably-true arm's `enabled=false` still disables the model and a provably-false arm's never applies, but when the arm's condition can't be evaluated (`target.name`, a macro call, a `{% for %}` header, a `{% set %}`-bound name) the model now stays in the graph, warns once naming the unknown condition, and is marked unverifiable — where before the gated `enabled=false` silently dropped live models. `execute` evaluates as parse-time `false`, matching dbt's parser context.
- `config()` calls inside `{% %}` statement tags are now read — `{% do config(…) %}` and `{% set _ = config(…) %}` configure the model exactly like `{{ config(…) }}`, matching dbt.
- `ref()`/`source()`/`config()` inside deferred definition bodies — `{% macro %}`, `{% test %}`, `{% docs %}`, `{% materialization %}`, `{% verification %}` — no longer configure the model or become dependency edges, and calls in statically-dead branches no longer edge, both matching dbt's own static extractor. Calls in unresolvable arms still contribute edges and (for non-`enabled` keys) config conservatively.
- Models whose only parse failure was a `{{ }}` clause macro behind a
  keyword-shaped word — `where id is not null {{ group_by() }}`,
  `where v = status {{ m() }}` — no longer report as unparsable SQL:
  when the strict renders all fail, they retry under a looser boundary
  that counts literals and column-named non-reserved words as
  completing the expression, and the rescued parse stays marked so
  absence-proving rules report nothing.
- Source mode now evaluates the value-returning project macros dbt
  resolves in `config(enabled=…)` and in `{% if %}` gate conditions —
  `my_macro(…)` and `<project>.my_macro(…)` calls whose bodies are
  straight-line `{% set %}` assignments, raise/log-only `{% if %}`
  blocks, and a final return (positional and keyword arguments,
  signature defaults, and nested project macros included, up to a
  depth cap) — so a project like `{{ config(enabled=acme.bool_var('x',
  false)) }}` disables the model just like real dbt instead of
  warning unprovable. Macro calls outside that shape, package macros,
  `adapter.dispatch`, and calls past the depth limit still keep the
  resource enabled and marked unverifiable, and the "could not be
  evaluated" warnings now fold by expression — the same call across
  many files reports as one line naming the file count and the first
  occurrence, while distinct expressions still warn separately.

## [0.7.2] - 2026-11-16

### Added

- An opt-in `unparsable_sql` lint rule (off under `standard`, on under
  `strict` or via `--rules`/`rules:`) turns each model the SQL rules had
  to skip into a finding — `<model> was skipped by SQL rules: <reason>`,
  anchored at the model file — while the `unparsed_models` summary tally
  keeps counting it exactly as before.

### Changed

- `cartesian_join` findings now spell `ref()`/`source()` calls in the
  quoted raw join arm as the relation they read — `{{ ref('base') }} b`
  reads `base b`, a `v=`/`version=` pin reads `base.v2`, and
  `{{ source('raw', 'events') }}` reads `raw.events` — while any other
  `{{ }}` expression collapses to `{{…}}`. Finding locations and counts
  are unchanged; when raw positions can't be paired with the judged
  joins the message still falls back to the judged text.

### Fixed

- `dbtl lint` in manifest mode now counts literal `ref()`/`source()`
  calls inside Jinja branches dbt never rendered (`target`-gated arms,
  `{% if execute %}`) as possible consumers — a lint-only judgment that
  never joins the dbt-faithful lineage graph.
- Fewer models are skipped as unparsable SQL: a `{{ }}` standing where a
  whole clause goes (directly after a complete expression) renders as
  whitespace, and a `{{ }}` on an `IN`/`ANY`/`SOME`/`ALL` right-hand side
  renders as `(NULL)` — both shapes parse under every supported dialect,
  including a manifest's `adapter_type` dialect for models carrying only
  `raw_code`.
- Fewer models are skipped as unparsable SQL: the strip that blanks a
  separator `{% if not loop.last %} SEP {% endif %}` leaves dangling on
  a `{% for %}` body's last iteration now counts each string literal,
  quoted identifier, or dollar-/`q'[..]'`-quoted body it skips over as
  an operand. `IN ('1', '2')` under an `OR` loop separator parses on
  every dialect again, and a `,` join in front of a quoted relation
  keeps its `cartesian_join` finding.
- The auto-detected-manifest staleness warning and source-mode `--watch`
  no longer count files `dbt parse` never reads. Both now compare
  against the same input set — the `.sql`/`.py`/`.yml`/`.yaml`/`.csv`/
  `.md` files under the project's configured `*-paths` (`model-paths`,
  `seed-paths`, `snapshot-paths`, `macro-paths`, `analysis-paths`,
  `test-paths`, `docs-paths`, with dbt's defaults and the legacy
  `source-paths`/`data-paths` aliases) plus every root-level
  `.yml`/`.yaml` file and `.dbtignore`. Writes under `logs/`,
  `dbt_packages/`, `dbt_internal_packages/`, `target/`, dot-directories,
  or directories outside the resource paths (`venv/`, `node_modules/`,
  `build/`) can no longer trigger a stale warning or a watch reload;
  `target/compiled/` still reloads the view so a `dbt compile` refreshes
  the SQL preview. When `dbt_project.yml` is missing or unparsable the
  scan falls back to the previous broad walk while still excluding
  `logs/` and the package directories.

## [0.7.1] - 2026-11-16

### Added

- An opt-in `suppressions_without_reason` lint rule (off under
  `standard`, on under `strict`) audits `meta.dbtl` suppressions that
  record no reason — one finding per node listing the suppressed rule
  ids, pointed at the node's metadata declaration. Because it judges
  the suppression machinery itself, `meta.dbtl.ignore` (including
  `ignore: all`) and `.dbtl.yml` `exclude:` can never suppress it;
  while it runs, the summary counts `exclude:` entries without a reason
  (`N exclude entries in .dbtl.yml without a reason`, JSON
  `summary.exclude_entries_without_reason`).
- The lint summary now says WHY a model's SQL rules were skipped: the
  `N models skipped SQL rules (unparsable SQL)` line names each model
  with its reason — `parse error at L:C: …`, `depth limit exceeded`,
  `no query statement`, `dependency cycle` — and JSON carries the same
  map under `summary.unparsed_models.reasons` (`count`/`names`
  unchanged).
- The tab strip gains a context menu and drag-and-drop reordering.
  Right-clicking a tab — on its body or its `×` — activates it and
  opens a menu with `Close tab`, `Close other tabs`, and `Close tabs
  to the right`; the last two also sit on `W` and `R`. Items hide
  when they can't act (the fixed `⌂` home tab offers no `Close
  tab`, and the rightmost tab no `Close tabs to the right`). A
  left-button drag reorders a tab live, carrying its whole per-tab
  state — root, lineage view, cursor, history, collapse set, path
  anchor, column trace, and scroll — with it; home stays pinned at
  the left edge, so a drop onto it lands at the first model slot.
- `dbtl lint --fix` / `--fix-dry-run` now list every edit the run
  refused, not just warn on stderr. The text summary ends with a
  `N fix edits refused:` line followed by one `file: rule — reason`
  line per refusal — file drift, overlapping ranges, edits that would
  introduce a finding under another rule, findings the planner can't
  pin to literal bytes — and JSON carries the same rows under
  `summary.fix_refused` as `[{file, rule, reason}]` in file order.

### Fixed

- `dbtl lint --fix` no longer eats the comment following a deleted
  unread CTE — a `--`, `/* */`, or `{# #}` comment in a separator seam
  or beside the `with` keyword stays whole (with its whitespace) while
  the dead definition and its commas go. Comments inside a deleted
  definition still go with it: they documented the dead CTE, not its
  neighbours.
- `duplicate_output_columns` no longer reports a duplicate when
  same-named columns written in mutually exclusive `{% if %}`/`{% else %}`
  arms inside a CTE or derived table reach the outer query through
  `select *` — the arm each output name was written in now travels with
  the column through wildcard expansion, nested CTEs, and `union all`
  arms, so only names a single render could produce together count.
- Source mode recognizes `.py` model files: `dbt.ref()`/`dbt.source()`
  calls become edges, `dbt.config()` applies, and a config-less Python
  model takes dbt's `table` default over the project tree's
  `+materialized`.
- Source mode now synthesizes `versions:`-declared models the way a real
  manifest does. Each `v:` binds its implementation file — `defined_in:`,
  then the `<name>_v<v>` convention, with the latest also allowed to
  live in `<name>.sql` — into a `model.<project>.<name>.v<v>` node
  carrying the member's own path, raw code, and config, so member file
  stems are no longer separate refable models. A bare `ref('name')`
  resolves to `latest_version:` (or dbt's pairwise max over the declared
  versions), and literal `v=`/`version=` pins resolve to the exact
  member by verbatim version — `v='v3'` answers `v: 'v3'`, never `v: 3`
  — through SQL calls, project-macro expansions, and Python `dbt.ref()`
  alike. Enabled precedence folds in-file `config()` > version
  `config.enabled:` > model `config.enabled:` > the `models:` tree
  (addressed by the member fqn `[project, *dirs, name, v<v>]`); a
  disabled member drops and a pin on it reports as a disabled version.
  Version-level `description`, `deprecation_date`, `config:`, and
  `meta:` merge over the model-level declarations; `columns:`
  `include:`/`exclude:` markers slice the inherited set while a
  same-named def replaces its column (its tests union onto the
  inherited ones), and a version's own `tests:`/`data_tests:` replaces
  the model-level list outright; `unit_tests:` `versions:` filters
  expand one `unit_test…_v<v>` record per selected member. Shapes dbt
  hard-errors on — a repeated `v:`, an undeclared `latest_version`, a
  missing file, `<name>.sql` beside the family — warn and degrade
  rather than fail the load. As a result the
  synthesized `Dag` carries the versioned uids everywhere downstream —
  `ls`, the model list, `unresolved_references` pin checks, and
  `references_deprecated_model` all match manifest mode — while a
  non-literal `v=` still approximates to the family's latest member and
  `RefScope.versions` is now populated so pins judge like a manifest's.
- Source mode stops making lint claims it cannot prove around `enabled`
  expressions it cannot evaluate. An `enabled` that renders outside the
  evaluable subset — a `var()` with no value, a `target.*` read, an
  `env_var()` call — now keeps the resource (real dbt either resolved it
  or failed the whole parse) but marks it uncertain: findings naming the
  node or one of its neighbors are dropped, and degree-sensitive rules
  treat its edges as unprovable, matching how package-severed edges
  already under-report. A proven `enabled: false` still parks the
  resource under `disabled`. The evaluator also learned the Jinja `is`
  tests — `defined`, `undefined`, `none`, `boolean`, `number`,
  `string`, `sequence`, `iterable`, `mapping`, `even`, `odd`, and
  `sameas` on a literal, plus `is not` negations — following the
  real-dbt render semantics per scope (the project file and schema
  positions raise on a missing `var()`, while the node render tolerates
  it as `None`).
- Source mode now resolves `tags` the way dbt does: `+tags` rungs
  (accumulated outer level first), in-file `config(tags=…)` /
  `dbt.config(tags=…)`, and the schema entry's `config.tags:` union in
  that order with dedup — while a schema entry's bare `tags:` stays
  ignored. Exposures resolve `tags:`/`config.tags` and
  `config.group`/`+group` on the same wire rules dbt uses.
- Source mode stops clearing `loaded_at_field` on a `config:`-level
  `null` — only a table's top-level `loaded_at_field: null` clears,
  like dbt — reads `config()` argument shapes the way dbt's extractor
  does (`**{…}`/`*[{…}]` spreads bind, mixtures dbt rejects apply
  nothing), and emits dbt's `data-paths` deprecation warning.

## [0.7.0] - 2026-11-15

### Added

- An `unresolved_references` lint rule (on by default, warn) flags
  literal `ref()`/`source()` calls naming nothing the load could see —
  a typo'd model, an undeclared `source()` table, or a `v=` version pin
  that doesn't exist — positioning each finding at the call site.
  Judgment runs against the pre-prune name universe both load modes
  record: installed `dbt_packages/` resources resolve without their SQL
  being parsed, `enabled: false`-parked names report under their own
  "disabled" wording, `projects:`-declared cross-project refs and calls
  inside `{% if %}`/`{% elif %}`/`{% else %}` arms are never judged, and
  source mode skips version pins it can't verify. When declared packages
  aren't fully installed, missing names collapse into one summary
  warning instead of findings — they may live in a package `dbt deps`
  never fetched.
- An opt-in `models_without_unit_tests` lint rule flags models in a
  checked layer (default `marts`, tunable via `layers`) that carry no
  unit test — off under `standard`, on under `strict`. Models dbt can't
  unit-test never flag: `language: python` models and `materialized_view`
  materializations are excluded, while ephemeral models (which dbt does
  unit-test) stay checked.
- Three opt-in lint rules — `undocumented_exposures`, `model_too_long`
  (`max_lines`, default 300), and `layer_materializations` (per-layer
  `allowed` map) — all off under `standard` and on under `strict` — plus
  `required_meta_keys.resource_types` widening its target set to seeds,
  snapshots, sources, and exposures.
- `dbtl lint --fix` / `--fix-dry-run` — safe automatic repairs for the
  rules whose findings pin a determined edit (today `trailing_semicolon`
  and `unused_cte`; `--list-rules`'s `FIX` column and `--explain`'s
  `auto-fix:` line mark them). Fixes apply the planned byte deletions,
  re-lint to a fixpoint in the same run, and report what remains — a
  deletion that makes another CTE unread is cleaned up too. Edits refuse
  Jinja-covered or split template constructs, overlapping ranges,
  unparsable results, stale manifest/disk drift, and anything that
  would introduce a new finding under another rule; writes are atomic
  and preserve LF/CRLF and the final-newline state. `--fix-dry-run`
  prints a unified diff per file (stdout for the human formats, stderr
  for the machine ones) and writes nothing.
- Lint suppressions now carry a reason, and reports surface them.
  `meta.dbtl.ignore` accepts a map form — `ignore: {root_models: "pk
  enforced upstream", all: "imported model"}` — recording a reason per
  rule, with `meta.dbtl.reason` as the fallback for the map's `~`
  entries, the list form, and `"all"`. `.dbtl.yml`'s
  `lint.rules.<id>.exclude` accepts `{select: <selector>, reason: <why>}`
  objects alongside bare selector strings. A new `--show-suppressed`
  flag on `dbtl lint` and `dbtl check` lists the suppressed findings
  marked with their mechanism and reason (`text`/`concise`/`json`); the
  `sarif`, `junit`, `codeclimate`, and `github` formats never emit them,
  and suppressed findings never count toward `--fail-on`, the baseline,
  or the exit code.
- The lint report counts suppressed findings and names unparsable models
  in machine-readable form. The summary line gains `N findings
  suppressed (K meta.dbtl.ignore, M exclude; J without a reason)` when
  suppression dropped any, and `--format json` carries
  `summary.suppressed` (`{total, by: {exclude, meta}, without_reason}`)
  plus `summary.unparsed_models` (`{count, names}`) — the same set the
  text summary's "skipped SQL rules" line names.
- `--vars '<YAML|JSON>'` — a dbt-compatible variables map for source-mode
  parsing, accepted as a global flag on either side of a subcommand. The
  dict outranks `vars.yml` and `dbt_project.yml`'s `vars:` in every
  `enabled` render scope (the project file's `+enabled` keys, in-file
  `config()`, and schema files) and applies to every source-mode load
  the run performs: the graph, source-parsed `--diff` baselines
  (including `git:<rev>`), TUI reloads, and the `P` `dbt parse` handoff
  (which forwards the same text verbatim). Manifest mode ignores it with
  a warning.
- Source mode evaluates the broader `enabled` expressions real dbt
  accepts — `==`/`!=`/comparisons, `and`/`or`/`not` (with Python's
  operand-returning semantics), `in` over literal lists, parentheses,
  literals, `var('name'[, default])`, and `| as_bool` — through one
  shared evaluator used by in-file `config(enabled=)`, `+enabled` tree
  keys, schema `enabled:`/`config.enabled`, and generic-test `enabled`
  alike.
- Lint rule-set presets and category severities. `lint.preset: minimal|standard|strict` in `.dbtl.yml` (or `--preset` on `dbtl lint` and `dbtl check`) picks the base rule set a run starts from: `minimal` runs only the error-default rules, `standard` (the shipped default) runs every default-enabled rule, and `strict` runs the whole registry. `lint.categories: {<category>: error|warn|off}` pins a whole category above the preset and below `lint.rules.<id>`; `--rules` remains the authoritative selector above all of them. `--list-rules` shows the resolved severity/enablement under the active config alongside per-preset membership, and `--explain` reports the effective values.
- `?` full-text search now matches compiled SQL in addition to raw SQL,
  descriptions, and column names, so a `ref()`/`source()` target that only
  exists after Jinja expansion (`db.schema.table`) is findable too.
- The structure modal (Enter) shows the node's lint findings — the same
  findings the inspector pane lists — and the governance fields
  `language` (only when it is not `sql`), `incremental_strategy`,
  `deprecation_date`, and `constraints`. The `dbtl docs` node pages carry
  the same four fields as conditional heading bullets.
- `exposures_dependent_on_private_models` accepts an `allowed_access`
  list (`public`/`protected`/`private`, default `[public]`): only model
  parents whose declared `access` sits outside the list flag. Projects
  that never write `access:` — where dbt defaults every model to
  `protected` — can widen it to `[public, protected]`, and an explicitly
  empty list disables the judgment entirely.

### Changed

- `path:` selectors now follow dbt's `PathSelectorMethod`: the value is a
  project-root-relative path or glob matched against the node's
  `original_file_path` or any ancestor directory of it, or against the
  node's `patch_path` itself — so `path:models/marts` selects everything
  under that directory (sources and exposures included, whose declaring
  `.yml` IS their `original_file_path`), `path:models/**/schema.yml`
  reaches the nodes a `.yml` patches, and `path:models/**/stg*` reaches
  `stg*` files at any depth (`*`/`?`/classes never cross `/`). The old
  substring read is gone (`path:marts` no longer matches
  `stg_marts.sql`); the resource-relative form still matches for
  compatibility but prints a one-time deprecation warning naming the
  project-relative rewrite — on `ls`/`lint`/`docs`/`check`, `.dbtl.yml`
  `exclude:` entries, and in the TUI's notice feed.
- `exposures_dependent_on_private_models` findings now name each parent's
  declared `access` value and the configured allow-list, since the rule
  judges "outside `allowed_access`" rather than "private" — including
  `protected` parents, which the dbt access default makes common.
- `rejoining_upstream` findings name B's non-data consumers in the
  message (`… (also read by exposure dash; endpoint consumers do not
  count as uses)`) when an exposure, metric, saved query, or
  `semantic_models:` entry also reads the bypassed hop — so "redundant
  hop" can't be read as "nothing consumes it". The judgment itself is
  unchanged: endpoints still don't count as data uses.
- `model_directories`, `naming_conventions`, and `unused_models` document
  that they classify a model prefix-first, then by directory, while
  `layer_violation` classifies edges directory-only — the long-standing
  semantics, now spelled out in `--explain`/docs instead of implied.
- `cartesian_join` no longer flags an explicit `CROSS JOIN` — the
  intentional spelling of a Cartesian product. Only conditionless joins
  report now: a bare `JOIN`, a comma-separated `FROM a, b` with no
  `WHERE`, or an `ON` that can never reject a row (`ON TRUE`, `ON 1=1`).
- `rejoining_upstream` findings now key on `(rule, node)` — the bypassed
  edge's endpoints were context, not identity, so a rejoin that gains
  another shared parent stays the same frozen finding. The baseline,
  `check --lint --diff`'s pre-existing comparison, and the SARIF / Code
  Climate fingerprints all follow the new key; baseline files written
  under the old related-bearing key still match on load, and rewrites
  emit the new shape.

### Fixed

- Source mode reads `unit_tests:` declarations from schema/property YAML
  and attaches the same `kind: "unit"` test metadata manifest mode
  produces — `given:`/`expect:` row counts (a `format: csv` block counts
  the records dbt parses it into), `versions: {include, exclude}`
  expansion over `<model>_v<version>.sql` member files, and
  `config.enabled` as the only disable channel — through the one
  `RawManifest`/`Dag::build` path, so `test_count` and the consistency
  contract hold between the modes.
- A schema file whose `enabled:`/`config.enabled:` value is a `{{ … }}`
  Jinja string no longer drops the whole file: the raw value now
  evaluates through the shared expression evaluator at the right stage,
  so the file's other declarations (descriptions, columns, tests,
  sources) survive, and a value that cannot be proven `false` keeps the
  resource enabled with one warning — matching dbt's `disabled` parking
  only on a proven `false`.
- `model_fanout` no longer stops counting leaf children the moment one of
  them feeds an endpoint resource: a leaf is now a model with no
  data-resource children of its own, so a reporting model read only by an
  exposure, metric, saved query, or `semantic_models:` entry still counts
  toward the hub's fan-out.
- Empty and whitespace-only `unique_key` values no longer count as
  configured: a scalar `unique_key: ""`, a list of blanks, and the valid
  entries in a mixed list now resolve the same way dbt treats them — the
  first two read as unconfigured (so `incremental_without_unique_key`
  still flags them), the third keeps only the real keys.
- A model whose SQL nests deeper than a small stack can walk — tens of
  thousands of `AND`/`||` terms or `UNION ALL` arms — no longer aborts
  `dbtl lint` (and CLL) with a stack overflow: a lexical depth bound
  estimates the parsed tree's depth before it is built, and over-limit
  models degrade to the unparsed/name-match path like any other
  unparsable SQL.
- `dbtl --diff <base> --select 'state:modified'` resolves the selector
  against the loaded diff: the `--diff` baseline now loads before
  `--select` is resolved, so `state:` atoms see real change state, and a
  selector whose first match is a non-model resource (an exposure caught
  by a `+` fan-out, say) now opens the first matching model instead of
  failing outright.
- `dbtl lint --write-baseline --rules X` no longer discards the baseline's
  other rows: a subset write merges into the file, rewriting only the
  rules that actually ran — rules `--rules` narrowed out or skipped for a
  missing input keep their frozen rows — instead of silently un-freezing
  violations the run never evaluated. A write also refuses to clobber an
  existing baseline it cannot read (unreadable or malformed file → input
  error), matching the read path's never-silently-unfreeze rule.
- `.dbtl.yml` reports better and validates tighter: a `lint.rules.<id>`
  entry that isn't `true|false` or a settings table now names the key and
  the accepted forms instead of a generic enum error; empty or whitespace
  strings in `naming_prefixes` and list parameters are config errors
  instead of match-everything values; `unused_models.layers` accepts
  layers named in `lint.naming_prefixes`; and a malformed
  `meta.dbtl.ignore` warns once per node while still suppressing nothing —
  including a list that mixes valid ids with non-string items or a
  `dbtl:` value written as a JSON-encoded string, both of which now fail
  loudly instead of suppressing partially or silently.
- Source mode now follows `ref()`/`source()` calls made inside
  project-local `{% macro %}` bodies — bound arguments, defaults, nested
  calls, project-qualified invokes, and provable `adapter.dispatch()`
  names produce the same graph edges real dbt records, so macro-carried
  dependencies no longer trigger false `root_models`/`unused_sources`
  findings (calls that can't be proven still suppress those claims
  instead of faking edges).
- Source-mode SQL parsing now renders Jinja the way the file lexes it —
  `{{ }}` inside string literals expands without the tag's own quotes
  closing the string early (`'{{ var('x') }}'` parses), backslash
  escapes, `#`/`//` line comments, `--` comment spacing, nested `/* */`
  blocks, and `E'…'`/`x'…'`/`r'…'`/`b'…'`/`u&'…'`/`q'[x]'` string
  prefixes follow the selected dialect (Snowflake, BigQuery, MySQL and
  friends escape `\`; Generic does not), and tags glued into identifiers
  or sitting in name positions (`{{ c }}_sum`, `total_{{ c }}`,
  `{{ var('s') }}_raw.tbl`, `FROM {{ var('t') }}`) render as identifiers
  instead of splitting the name or producing `FROM NULL`. Unclassified
  `{{ }}` expressions emit a unique generated name rather than `NULL`,
  so two placeholder items no longer fold into a fake
  `duplicate_output_columns` hit, a select-list macro line can't pose as
  the previous column's alias, a `{{ ref('events') }}_2024` suffix keeps
  the glued identifier instead of a broken `"events"_2024`, and
  generated names never surface as hard-coded relations, CTE reads, or
  unknown columns — including a `ref('x')` that happens to share a name
  with an in-file CTE, which now correctly leaves the CTE flagged
  unread. Lint findings from rendered SQL keep mapping back to the raw
  source positions.
- Manifests for `versions:`-ed models parse again: dbt writes `version` /
  `latest_version` as a JSON number for `v: 1`-style declarations (and a
  string for `v: beta`-style ones), which previously failed the whole
  manifest load with `invalid type: integer '1', expected a string`.
- Model versions are counted as one logical model and can be addressed by
  versioned name: `source_fanout`, `model_fanout`, and `too_many_joins`
  fold `fct_orders.v1`/`v2`/`vbeta` into a single `(package, name)` family
  instead of inflating per-version, while `ls`, the TUI list and lineage
  views, `columns`, generated docs, and the browser engine name each
  version distinctly — `dbtl ls 'fct_orders.v1'` selects exactly that
  spelling like real dbt — and a `versions: include:`-scoped unit test now
  attaches to its declared version rather than an arbitrary same-named one.
- `unknown_column_reference` no longer misreads date-part keywords in
  date functions, same-SELECT aliases in `WHERE`/`GROUP BY`/`HAVING`/
  `QUALIFY`/`ORDER BY`, or an `UNNEST`'s table alias as upstream columns.
- Source mode now reads `config:` blocks on sources and source tables —
  `enabled` (source-level disables every table; a table's `enabled: true`
  re-enables it), `freshness`/`meta` in dbt's per-level config-over-
  property precedence (table > source > `sources:` tree), `loaded_at_
  field` property-over-config within each level (explicit `null` clears),
  and union-accumulated `tags` — and honors `enabled: false` on generic
  tests under either spelling, so disabled source tables and tests no
  longer appear in the graph or inflate lint/test counts.
- Source mode also accepts the `config({...})` positional-dict spelling of
  `config()` kwargs (same ordered last-wins/merge semantics) and the
  deprecated `data-paths` alias for `seed-paths` (declaring both warns).
- `dbtl lint --source` on large projects is much faster: each `.yml` is
  read and scanned for `- name:` entries once instead of once per
  finding, and excerpts slice only the annotated lines. A finding's
  line lookup is also section-aware now, so a model and a source table
  sharing a name no longer resolve to the wrong `- name:` entry.
- `duplicate_output_columns` no longer flags colliding names an un-aliased
  expression merely derives (`sum(a), sum(b)` → `sum`/`sum`, `count(*)`,
  `CASE`, `a::int` → `a`): only Postgres and Redshift actually assign such
  names, so the repeats count solely under those dialects while written
  aliases and identifier columns still flag everywhere.
- `cartesian_join` and `hard_coded_references` no longer read
  `FROM t, t.arr`-style correlated array factors as a second relation or a
  written dependency, and `hard_coded_references` now also excuses `dual`,
  `information_schema` at any qualification depth (including dots inside
  one quoted name), and `FROM 'data/x.parquet'`-style file literals.
  `cartesian_join` findings quote the raw SQL join arm when source
  positions pair, and a model whose render produces no statements —
  whitespace, comments, or an output-less `{{ config() }}` — is judged
  empty instead of counted among the unparsable.
- Source-mode raw SQL now renders Jinja template blocks, loops, and
  non-`FROM` branches instead of choking on them: `{% set x %}…{%
  endset %}`, `{% macro %}…{% endmacro %}`, and `{% call %}…{% endcall
  %}` bodies (nested forms included) are template-side text and blank
  out whole, so their interior SQL no longer splits a model into phantom
  statements; a `{% for %}` body's trailing `{% if not loop.last %}`
  separator (`union all`, `,`, `and`, `or`) is blanked on a parse retry
  so one-iteration renders still parse; and mutually exclusive `{% if
  %}`/`{% else %}` arms in non-`FROM` positions (`where`, `join … on`,
  `limit`, whole-statement splits) no longer combine — the render falls
  back to one arm's worth of SQL, so `duplicate_output_columns`,
  `unused_cte`, `hard_coded_references`, and `cartesian_join` only
  report findings a single real render can produce. `{% else %}from …`
  arms still union as `FROM` items (the repeated `from` blanks under
  the branch comma, so `from` never poses as a written relation), a
  `{% for %}`'s `{% else %}` correctly renders its empty-iteration
  fallback instead of a fake union member, and both branch alternatives
  keep their `ref()`/`source()` graph edges — only the
  simultaneous-execution lint claims went away.

## [0.6.4] - 2026-11-13

### Changed

- The docs site is easier to drive with a keyboard and assistive tech:
  single-key shortcuts can be switched off from the status line, code blocks
  are only tab stops while they actually scroll, and search results rank
  titles and headings above body text.
- The lint tally's `N models skipped SQL rules (unparsable SQL)` line now
  names the models — up to ten in `unique_id` order, then `+K more` — so
  an unparsable file surfaces by name instead of only inflating a count.
  JSON and the other machine formats are unchanged.
- `dbtl lint --help` and `dbtl check --lint`'s flag help now name both
  suppression routes — `.dbtl.yml`'s `lint.rules.<id>.exclude` selectors
  and a node's `meta.dbtl.ignore` — and the project-config docs document
  the `reason:` convention (ignored by `dbtl`, kept for humans) plus the
  shared-dimension example (`ignore_shared_parents: ["dim_*"]` /
  `exclude: ["dim_*"]`).

### Fixed

- Source mode now resolves `var('name'[, default])` (optionally
  `| as_bool`) in `+enabled` config-tree keys and in-file
  `config(enabled=…)` calls, through the same var tables dbt renders
  each in — `vars.yml` for `dbt_project.yml`'s own `+enabled` strings,
  the var table a resource's `config()` sees (`vars:`, or `vars.yml`
  when declared, with project-scoped keys shadowing the top level). A
  `var()`-gated `enabled` no longer lists models dbt parks disabled; a
  value dbt's boolean validation would reject keeps the node enabled
  with a warning naming the file or tree level.
- Subcommand `--help` no longer advertises global flags the subcommand
  does not accept — `dbtl ls --help`, for example, omits `--catalog` and
  `--run-results`. Passing one explicitly still fails with the usage
  error naming the unsupported flag.
- Documentation drift corrected across the site and README: the lint
  example tallies match the sample project (10 errors / 38 warnings /
  17 rules / 3 skipped), the report-format count is eight, `o` opens the
  model's file in `$VISUAL` (falling back to `$EDITOR`), `r` reloads the
  data source, the model list drawer covers widths 50–79, scrolling
  modals describe their real close keys, and lint rules are grouped by
  the registry's own categories.
- Closing the stdout pipe early (`dbtl ls … | head -1`, `dbtl columns … |
  head`, `dbtl docs … | head`) now exits cleanly instead of panicking on a
  broken pipe — every CLI stdout write goes through one writer that treats
  `EPIPE` as a normal end of output.
- `dbtl lint` no longer reports false positives from Jinja structure it
  can't see through: `cartesian_join` ignores the comma the SQL render
  places between `{% if %}`/`{% elif %}`/`{% else %}` arms (a branch
  union, not a written join — a literal `FROM a, b` still flags),
  `multiple_sources_joined` counts `source()` calls in mutually exclusive
  arms once (they never execute in one render; the graph's edges are
  unchanged), and `unused_cte` treats a CTE name passed to a macro as a
  string argument (`{{ join_x('cte_name') }}`) as read.
- Lint gate messages (`dbtl check --lint` rows, `gates[].message` in the
  JSON report) now render source nodes through the shared display-name
  helper as `<source>.<table>` — two same-named tables from different
  sources no longer collapse into one ambiguous `orders, orders` entry.

### Added

- `SECURITY.md` with private vulnerability-reporting instructions.
- A generated `docs/reference/themes.md` page lists every theme role a
  custom theme file may set, sourced from the same table the parser
  accepts, and the CLI reference now lists the accepted `--sql-dialect`
  spellings. Undocumented features covered: `e` export file names, the
  `Cmd-` key terminal requirement, bare-`dbtl` non-TTY behaviour, and
  the `--watch` poll interval and watched file set.
- `tests/doc_links.rs` now scans `site/src/content/docs/**` too — `dbtl`
  invocations in fenced blocks and inline code are checked against the
  flags each subcommand actually accepts.
- A stale auto-detected manifest now warns on stderr: when `--project`
  picks `<project>/target/manifest.json` and project files
  (`.sql`/`.py`/`.yml`/`.yaml`/`.csv`, `target/` itself excluded) are
  newer, the warning names the count and the newest file and suggests
  `dbt parse` or `--source`. Explicit `--manifest`/`--source` never warn.
  In the TUI the same warning lands in the startup notification.
- `select_star` gained an opt-in `allow_final_star_over_single_cte`
  parameter (`.dbtl.yml`, default `false`): a final `select *`/`t.*` that
  reads exactly one CTE naming every column explicitly no longer flags —
  the "close the model over `final`" idiom. Every other wildcard shape
  (joins, subqueries, real tables, a `*` inside the CTE, UNION arms)
  still flags.
- `rejoining_upstream` gained `ignore_shared_parents` (a dbt-selector
  list, default empty): shared parents (the A node) matching the list are
  exempted, so a dim legitimately joining at both hops stops flagging —
  `exclude:` still matches the flagged hop (B). `state:` selectors are
  rejected at config load; there is no diff to evaluate them against.
- Docs site: a Guides section with walkthroughs for adopting lint on an
  existing project, reviewing a pull request, and exploring a large
  project; an FAQ covering the verified dbt versions; and direct links
  to the playground from the home page, footer, and getting-started
  pages.

## [0.6.3] - 2026-11-13

### Added

- The docs site gained a changelog page at
  https://hytfjwr.github.io/dbtl/changelog/, rendered from this file at
  each release and linked from the footer and the docs menu.
- The playground now runs the real `dbtl` engine — the Rust code compiled
  to WebAssembly — inside a Web Worker in the browser. Selector matching,
  lineage, `lint` output (positions, excerpts, help/docs links, exit
  codes), and column-level lineage are the engine's own output, with a
  server-rendered snapshot of the default run shipped in the initial
  HTML. Model SQL and `.dbtl.yml` can be edited and re-linted in place,
  and a local `manifest.json` can be dropped onto the page — nothing is
  uploaded anywhere.

### Changed

- The docs site now ships a sitemap and Open Graph/Twitter card
  metadata (including a share image) so its pages preview correctly
  when linked, page titles name their nav group, and muted text and
  control borders meet contrast minimums in both themes.

### Fixed

- The docs site on phones and narrow windows: the menu drawer scrolls to
  the last link instead of stopping at the first screenful, and the page
  behind it no longer scrolls or stays reachable to assistive technology
  while it is open. Inline code wraps on small screens, the playground's
  selector field fits and no longer triggers focus zoom on iOS, heading
  anchors show on touch screens, the search dialog has a close button,
  and below 1180px a collapsible "On this page" list replaces the hidden
  outline.

## [0.6.2] - 2026-11-13

### Breaking changes

- **The `text` report format was rebuilt.** `dbtl lint` and
  `dbtl check --lint` now render each counted finding as an annotated
  block — `error[rule]: message` over a `--> file:line:column` position,
  the source excerpt with the span underlined, and `= help:`/`= docs:`
  footers — followed by `Found N errors and M warnings in K files` and
  `N rules reported findings; M skipped (…)` summary lines. The previous
  per-rule `PASS`/`WARN`/`FAIL` lines with indented findings are gone:
  clean lint rules fold into a single `PASS lint: N rules clean` row,
  `dbtl check` keeps a `STATUS lint <rule>: N [new] finding(s)` row for
  each tripped rule only, and `dbtl lint` reports skipped rules on the
  summary line instead of `SKIP lint <rule>:` rows. Scripts parsing the
  old layout should switch to `--format concise` or a machine format.
- **The lint rule `undocumented_public_models` was removed.** It flagged
  the same missing model and column descriptions `undocumented_models` and
  `undocumented_columns` already report, so every public model's gap was
  listed twice. The id stays reserved: naming it in `.dbtl.yml`, `--rules`,
  or `--explain` is a usage error that points at the two replacements, and
  baseline entries for it are ignored with a single stderr warning
  (`warning: baseline: ignoring N entries for removed rule
  undocumented_public_models`). Point any configured entry at
  `undocumented_models`/`undocumented_columns` instead — and regenerate the
  baseline (`dbtl lint --write-baseline`) to drop its stale rows.
- **The default lint severities were re-tiered.** Only rules that flag a
  broken guarantee or a build-time failure default to `error` now:
  `missing_primary_key_tests`, `public_models_without_contract`, and
  `unknown_column_reference` (raised from `warn` — a column the upstream
  model doesn't emit fails in the warehouse at run time). Every other rule
  ships at `warn` so it reports without gating: the ten former `error`
  rules `direct_join_to_source`, `multiple_sources_joined`, `source_fanout`,
  `model_fanout`, `root_models`, `rejoining_upstream`,
  `marts_depend_on_source`, `undocumented_models`, `naming_conventions`,
  and `layer_violation` now warn by default. The findings themselves are
  unchanged — the same projects report the same rows, fewer of them gate.
  Opt any rule back into `error` explicitly where it should keep failing
  builds:

  ```yaml
  # .dbtl.yml
  lint:
    rules:
      root_models: {severity: error}
      naming_conventions: {severity: error}
  ```

### Added

- Lint findings carry positions: `.yml` attribute findings underline their
  declaring `- name:` value, and the SQL rules (`select_star`,
  `hard_coded_references`, `cartesian_join`, `unknown_column_reference`,
  `forbidden_patterns`) underline the offending syntax in the model's
  `.sql` file — additional occurrences ride as secondary labels. A
  position a rule can't pin exactly is left file-scoped rather than
  guessed.
- Graph-rule findings point at the offending `ref()`/`source()`/`config()`
  call site in the model file rather than only naming the file, related
  nodes are named (`source.name.table`, `name.vN`, plain names), and a
  help suggestion appears when a staging replacement is uniquely
  identifiable.
- Source mode loads the same governance and config fields as manifest
  mode — `access` (models default to `protected`), `group`,
  `contract.enforced`, `constraints`, `incremental_strategy`,
  `deprecation_date`, and `language` — through the same
  in-file → schema.yml → project-tree precedence chain as `materialized`.
- `--format concise` on `check`/`lint`: one finding per line as
  `file[:line[:column]]: severity[rule] message` for editors and grep.
- `--color auto|always|never` on `check`/`lint`: ANSI styling for the
  stdout human formats, honoring the terminal and `NO_COLOR`/
  `CLICOLOR_FORCE` under `auto`. Report files, machine formats, and the
  step summary are always unstyled, and a closed stdout pipe
  (`dbtl lint | head`) ends the report without panicking.
- Three lint rules. `unused_models` (default: staging + intermediate
  layers, retargetable via `layers`) flags a model nothing reads — any
  downstream counts, including exposures, semantic models, and consumers
  hidden by package pruning; `references_deprecated_model` flags a node
  whose direct parent carries a `deprecation_date`, pointing at the
  offending `ref()`/`source()` call; `undeclared_warehouse_columns`
  reports warehouse columns the node's declared schema never mentions
  (models, seeds, and snapshots; `--catalog` required). Source mode now
  reads `semantic_models:` entries — including `enabled: false` under
  either spelling — so a model consumed only by the semantic layer
  answers "used" exactly like manifest mode.
- Four lint rules (36 → 40). `trailing_semicolon` (error, graph-only —
  it reads `raw_code`, so it runs even where no SQL parser is available)
  flags a model whose SQL ends with a `;` after trailing whitespace,
  comments, and non-outputting Jinja tags are discounted, and points at
  the semicolon itself; `duplicate_output_columns` (error) flags a final
  SELECT emitting one output name twice — unquoted names compare
  case-insensitively, quoted names case-sensitively, and an expandable
  wildcard's carried columns count — pointing the primary position at
  the repeated name's second occurrence; `unused_cte` (warn) flags a
  WITH clause nothing reads, from the body, a sibling CTE, or a nested
  query — a recursive CTE's self-reference never counts; and
  `order_by_without_limit` (warn) flags a final `ORDER BY` with no
  `LIMIT`/`FETCH`/`TOP` (an `OFFSET` alone is not a bound), pointing at
  the sort expressions. Python models are out of scope, and any position
  the raw source can't confirm is left file-scoped rather than guessed.

### Changed

- Lint findings now carry precise positions and guidance. `.yml` findings
  (descriptions, tests, freshness, contract columns) point at the
  declaring `- name:` entry's line, column and end column in text,
  markdown, junit, json, github, sarif and codeclimate output, and the
  finding anchor prints `file:line:column` — findings that only name a
  file no longer print a guessed `:1` (SARIF/codeclimate keep their
  format-required `startLine`/`begin` stand-ins). The json report also
  emits each finding's `label`, `help` and a per-rule `docs_url`, SARIF
  rules carry `help`/`helpUri`, and `lint --explain` shows `Help:` and
  `Docs:` lines.

### Fixed

- The `--select` help text now describes what the flag accepts: a model
  name or a selector spec — its first match opens in a tab and
  must be a model — and notes that `state:` atoms cannot match (the flag
  resolves before `--diff` loads).
- Lint rules no longer flag what they can't establish. `root_models` and
  `unused_sources` ignore neighbours removed by package pruning (a model
  whose only parent is a pruned package node is not a root, and a source
  whose only consumers live in a pruned package is not unused), and
  `root_models` also skips models whose `ref()`/`source()` calls never
  resolved to an edge — a root is only reported when every dependency
  call resolved.
- `layer_violation` now only judges the data-flow layers
  (`staging`/`intermediate`/`marts`): `utilities/` helpers and unmapped
  directories carry no direction, and both edge endpoints must be
  root-project models, so package taxonomy no longer fabricates
  backwards flows.
- `incremental_without_unique_key` skips the strategies dbt never keys
  on (`append`, `insert_overwrite`, `microbatch`) and names the
  configured `incremental_strategy` in its message.
- `missing_primary_key_tests` no longer treats a declared `primary_key`
  constraint as a substitute for a test — most warehouses never enforce
  it. Set `accept_primary_key_constraint: true` where the warehouse
  does. Both it and `undocumented_models`/`undocumented_columns` accept
  a `resource_types` list (`model`/`snapshot`/`seed`, plus `source` for
  columns) so snapshot/seed governance can be enforced or silenced
  deliberately.
- The SQL rules stay in their lane: python models are never scanned as
  SQL, a model whose SQL exists but fails to parse is counted in the
  report summary (`N models skipped SQL rules`) instead of silently
  passing, `cartesian_join` catches a comma-`FROM` without `WHERE` and
  never-rejecting `ON` conditions (`ON TRUE`, `ON 1 = 1`),
  `hard_coded_references` ignores `information_schema` reads at any
  qualification depth and accepts `ignore:` glob patterns for
  known-staging metadata, and `select_star`/`cartesian_join` cover UNION
  arms and `|>` pipe projections. `forbidden_patterns` stays a raw-text
  rule and no longer counts its matches against the unparsed tally.
- `warehouse_type_drift` compares types accurately: names are
  case/whitespace-normalized, a one-sided argument tail (`numeric` vs
  `numeric(10,2)`) still matches, and common plus adapter alias families
  are honoured under the active SQL dialect — BigQuery `INT64` vs
  declared `bigint` is no longer drift, and Snowflake `NUMBER` only
  counts as integer-shaped at scale 0. Catalog column lookup is
  case-insensitive. The TUI's per-model "last run" notes use the same
  comparison, so TUI and `dbtl lint` now agree on drift.
- Source-mode fidelity: a source's `schema` defaults to the source name
  when omitted, generic tests read `column_name` from `kwargs` (legacy
  and `arguments:` spellings), and blank-only column descriptions count
  as missing.

## [0.6.1] - 2026-11-12

### Breaking changes

- **The truecolor theme presets were replaced by original palettes** named
  `dark`, `dusk`, `light`, and `warm`; the old preset names are gone. An
  unknown name passed with `--theme`/`DBTL_THEME` exits `2` and lists the
  valid presets; a saved or configured name that no longer exists falls back
  to `default` with a warning. Pick a new preset with `dbtl --list-themes`,
  and update any `theme:` name or custom theme's `base:` that pointed at an
  old preset.

### Added

- Documentation site at https://hytfjwr.github.io/dbtl/, with search, a
  selector playground, and generated CLI, keybinding, lint-rule, and
  configuration reference. The README is now a short overview that links to
  the site.
- Releases now attach `demo.gif` — the recorded TUI demo, rendered at the
  release tag by the release pipeline (not covered by `checksums.txt` or
  attestations).

## [0.6.0] - 2026-11-12

### Breaking changes

- **Exit codes are now classified.** Gate failures still exit `1`, but usage
  and configuration errors now exit `2` and input errors (missing manifest,
  unreadable baseline, unresolvable git ref) exit `3`. Scripts that treated
  every non-zero code alike need no change; scripts that matched `1` for
  "anything went wrong" should match on non-zero instead, or use the new
  codes to distinguish a failed gate from a bad invocation. See
  [the exit-code table](https://hytfjwr.github.io/dbtl/configuration/exit-codes/).
- `dbtl impact` now reads `.dbtl.yml` and exits `2` on a malformed file.
- **The generated docs layout changed.** `dbtl docs` now writes node pages
  into per-resource-type directories (`models/`, `sources/`, `exposures/`,
  …) and carries new sections (SQL, column lineage cells, lint violations,
  owner/tag/group index pages). A committed docs tree must be regenerated
  once — `dbtl docs --out <DIR> --clean` removes the stale pages safely.

### Added

- `--catalog <path>` selects the warehouse `catalog.json` explicitly
  instead of only auto-detecting a sibling `target/catalog.json`. The
  data-input flags are now global — they bind before or after a
  subcommand — and a flag a subcommand does not consume is rejected as a
  usage error.
- `dbtl lint` subcommand: the static rule set on its own, with
  `--write-baseline`/`--no-baseline`, `--list-rules`, `--explain`, and the
  full report-format set.
- Lint rule registry: named rules with declared severities, parameters, and
  required inputs; a rule whose input is missing reports `SKIP` instead of
  failing. 15 additional graph/metadata rules ship at `warn` severity,
  plus SQL-backed rules (`select_star`, `hard_coded_references`,
  `cartesian_join`, `unknown_column_reference`, `forbidden_patterns`) and
  catalog-backed drift rules (`warehouse_type_drift`,
  `columns_missing_in_warehouse`).
- Project-local `.dbtl.yml`: per-rule enables, severities, thresholds,
  selector-based excludes, naming prefixes, `check.gates` severity/parameter
  policy, and `docs` options — plus per-node `meta.dbtl.ignore` suppression.
- Lint findings surface in the TUI by severity: the Lint lens tints each
  node by its worst finding, `F` filters the model list to linted nodes,
  `n`/`N` cycle through findings while the lens is active, and the
  inspector, the home Health line, and the stats worklist split counts
  into errors and warnings.
- `dbtl ls`: evaluate dbt selectors non-interactively (`names`/`uids`/
  `selector`/`json` output). `--select`/`--exclude` now also scope `check`,
  `lint`, `impact`, and `docs`.
- `--diff git:<rev>`: compare against the project as committed on any
  revision, materialized read-only via `git ls-tree`/`git cat-file` — no
  checkout needed.
- `dbtl check` gate policy is configurable: `--gate <id>=<severity>`
  overrides a gate's severity, the `docs_drift` gate reads a generated-docs
  directory via `--docs-dir`, and a gate missing its inputs reports `SKIP`.
- `dbtl check`/`lint` report formats: one `dbtl.report/v1` document rendered
  as `text`, `markdown`, `json`, `github` annotations, `sarif`,
  `junit`, or `codeclimate`; `--report <FMT>:<PATH>` writes files,
  `--step-summary` appends to `GITHUB_STEP_SUMMARY`, `--path-prefix`
  rewrites paths for repository subdirectories.
- Composite GitHub Action at the repository root (`uses: hytfjwr/dbtl`):
  installs a release binary, runs `dbtl check` with annotations, a step
  summary, optional SARIF upload and a sticky PR comment. A
  `.pre-commit-hooks.yaml` ships `dbtl-lint` hooks.
- `dbtl completions` (bash, zsh, fish, powershell, elvish) and a `dbtl man`
  roff page; both ship pre-generated in the release archives.
- Release artifacts for Windows (`x86_64-pc-windows-msvc.zip`) and musl
  Linux (`x86_64`/`aarch64-unknown-linux-musl.tar.gz`), published with
  `checksums.txt`, build-provenance attestations, and CycloneDX SBOMs.
- Generated reference documentation under `docs/reference/` (CLI,
  configuration, keybindings, lint rules) and JSON schemas under `schema/`.
- `dbtl docs` pages can carry warehouse and run metadata:
  `--catalog`/`--run-results` (or `docs.catalog`/`docs.run_results` in
  `.dbtl.yml`) opt each page into warehouse type/rows/size bullets and
  last-run/`unique_key`/`loader`/freshness lines.

## [0.5.3] - 2026-11-11

### Added

- Mouse support throughout: hit-target routing, click/drag/double-click
  classification, drag-to-pan the lineage, pane-border resizing, minimap
  scrubbing, hover accent and tooltips, right-click node menus, and clicks
  that confirm on release.
- A persistent tab strip for model roots (`O` opens, `{`/`}` cycle, digits
  jump, `X`/`Ctrl-w` closes) and a fixed `⌂` home tab with project health
  and next actions.
- An always-on inspector pane beside the lineage (`I` cycles auto/on/off).
- Stacked toasts and a bounded notification center (`Ctrl-n`, `!N` unread
  chip).
- Responsive layouts: a too-small screen under 50×12, a list drawer under
  80 columns, resizable pane splits with persisted widths.
- List upgrades: width-tiered columns, group folding, sticky headers.
- Search history, palette recents and `@model` search, help filtering,
  clickable status line with contextual hints, modal dimming.

## [0.5.2] - 2026-11-10

### Added

- Static project-structure lint rules, evaluated in `dbtl check`, the TUI
  Lint lens, and generated docs.
- Column-level lineage v1: a real SQL parser resolves column references
  through FROM/JOIN scope, with a per-model name-match fallback.
- Column focus in the TUI: traced-column lineage, a ColumnImpact lens, and a
  column modal; `Enter` structure view shows one-hop column counts.
- Column-level breaking-change analysis for `--diff`.
- Sibling-group collapse: oversized same-parent columns fold into `+N more`
  markers.
- Column-test badges, `relationships` targets, and the PrimaryKey lens.

## [0.5.1] - 2026-11-10

### Breaking changes

- **Package scope defaults to the root project.** Installed-package nodes no
  longer appear unless `--include-packages` is passed; `--project-only`
  became the deprecated alias for the new default.
- **`--project-only` is deprecated.** It still parses for compatibility but
  is a no-op — the default scope already is the root project — prints a
  deprecation warning, and conflicts with `--include-packages`. Drop the
  flag; add `--include-packages` only where the wider scope was wanted.

### Added

- Column-level lineage v0 (name matching): `dbtl columns <node>.<col>` and
  per-column counts in the structure view.
- Compiled-SQL ingestion (`compiled_code`, `target/compiled/`) with a
  raw/compiled toggle in the `s` preview and `[stale]` staleness flagging.
- `meta:` dict import, `meta:` selectors, `group_by_meta` list grouping, and
  "affected owners" in the impact report.
- `{{ doc() }}` expansion in source-mode descriptions via `{% docs %}`
  blocks.

### Fixed

- The project name now comes from manifest `metadata.project_name` instead
  of a uid-segment heuristic.
- dbt Fusion `check` nodes are excluded and unknown `resource_type`s warn
  instead of loading silently.

## [0.5.0] - 2026-11-09

### Added

- `dbtl impact` and `dbtl check` subcommands: the PR impact pack and CI
  gates, sharing the `D` modal's payload.
- `run_results.json` ingestion: RunStatus/RunTime lenses, a status chip, and
  a runtime-weighted critical path.
- dbt selector syntax for `/` search (`!tag:x`, `!+name`, `!meta:k=v`,
  `!state:modified`) and `--select`.
- Semantic-layer resources (semantic models, metrics, saved queries), dbt
  unit tests, and governance fields (access, group, contract, version).
- Two-node path anchoring (`p`), full-text search, and a `y`-prefixed
  yank menu.
- Per-project UI state persistence and `config.yml` defaults.
- `dbtl docs --clean` and `--check` for generated-docs housekeeping.
- Shared-macro change detection in manifest-vs-manifest diffs.
- Criterion pipeline benches and a deterministic synthetic-project
  generator.

### Changed

- The crate split into a four-package workspace (`dbtl-core`, `dbtl-tui`,
  `dbtl-docs`, `xtask`); the render loop now redraws on dirty flags instead
  of an idle timer.

## [0.4.1] - 2026-08-18

Maintenance release — dependency updates only.

## [0.4.0] - 2026-07-03

### Added

- Whole-graph overview on the `w` toggle.

### Fixed

- dbt parsing fidelity: load warnings now surface, versioned `ref`s resolve,
  YAML snapshots parse, and name collisions no longer drop nodes.

## [0.3.2] - 2026-06-16

### Added

- PR Impact Pack: a reviewer-shaped report composing `--diff` results,
  impact counts, and selectors.
- `-v` is accepted as a `--version` alias.

## [0.3.1] - 2026-06-16

### Fixed

- `dbtl docs` per-node lineage figures now match the `m` yank exactly.

## [0.3.0] - 2026-06-16

### Added

- `dbtl docs`: static, committable Markdown documentation — a page per node
  with a Mermaid lineage figure, plus an index README.

## [0.2.3] - 2026-06-15

### Added

- `--diff` baseline comparison: Diff lens, `D` summary modal, and a status
  chip.
- dbt exposures render as downstream impact endpoints.
- Selector Composer: `!` yanks the lineage view as a runnable
  `dbt build --select` command.
- Horizontal mouse-wheel scrolling for the lineage pane.

## [0.2.2] - 2026-06-12

### Added

- Color themes: truecolor presets alongside the default palette, custom
  YAML themes, `--theme` and the `Ctrl-t` picker.

### Fixed

- Stack overflow on cyclic manifests, stale re-root history on reload,
  losing the TUI when the editor fails, DOT export escaping, and
  manifest/`dbt_project.yml` paths escaping the project root.

## [0.2.1] - 2026-06-12

### Fixed

- Sanitized node names in export paths, recursion on symlinked directory
  loops, multi-word `$VISUAL`/`$EDITOR` launching, clipboard fallback for
  yank, and Mermaid node-id collisions in export.

## [0.2.0] - 2026-06-12

### Added

- Syntax-highlighted SQL preview (strings, comments, Jinja).
- Path-edge highlight, compact density (`v`), and layer bands.

## [0.1.3] - 2026-06-12

### Changed

- Internal refactor: the library facade split into focused modules and the
  app into per-responsibility modules with per-frame memoization; render
  tests now run through the production styled-layout pipeline.

## [0.1.2] - 2026-06-11

### Added

- `P` runs `dbt parse` inside the app and adopts the compiled manifest.
- Two-click release pipeline: a bump PR, then an automatic release on merge.
- Homebrew and prebuilt-binary install documentation.

## [0.1.1] - 2026-06-11

### Added

- Release pipeline and a `--version` flag.
- CI and security workflows with Dependabot and supply-chain guards.

## [0.1.0] - 2026-06-11

### Added

- Initial release: a terminal UI for dbt model lineage, from a compiled
  `target/manifest.json` or straight from project source.

[Unreleased]: https://github.com/hytfjwr/dbtl/compare/v0.7.8...HEAD
[0.7.8]: https://github.com/hytfjwr/dbtl/compare/v0.7.7...v0.7.8
[0.7.7]: https://github.com/hytfjwr/dbtl/compare/v0.7.6...v0.7.7
[0.7.6]: https://github.com/hytfjwr/dbtl/compare/v0.7.5...v0.7.6
[0.7.5]: https://github.com/hytfjwr/dbtl/compare/v0.7.4...v0.7.5
[0.7.4]: https://github.com/hytfjwr/dbtl/compare/v0.7.3...v0.7.4
[0.7.3]: https://github.com/hytfjwr/dbtl/compare/v0.7.2...v0.7.3
[0.7.2]: https://github.com/hytfjwr/dbtl/compare/v0.7.1...v0.7.2
[0.7.1]: https://github.com/hytfjwr/dbtl/compare/v0.7.0...v0.7.1
[0.7.0]: https://github.com/hytfjwr/dbtl/compare/v0.6.4...v0.7.0
[0.6.4]: https://github.com/hytfjwr/dbtl/compare/v0.6.3...v0.6.4
[0.6.3]: https://github.com/hytfjwr/dbtl/compare/v0.6.2...v0.6.3
[0.6.2]: https://github.com/hytfjwr/dbtl/compare/v0.6.1...v0.6.2
[0.6.1]: https://github.com/hytfjwr/dbtl/compare/v0.6.0...v0.6.1
[0.6.0]: https://github.com/hytfjwr/dbtl/compare/v0.5.3...v0.6.0
[0.5.3]: https://github.com/hytfjwr/dbtl/compare/v0.5.2...v0.5.3
[0.5.2]: https://github.com/hytfjwr/dbtl/compare/v0.5.1...v0.5.2
[0.5.1]: https://github.com/hytfjwr/dbtl/compare/v0.5.0...v0.5.1
[0.5.0]: https://github.com/hytfjwr/dbtl/compare/v0.4.1...v0.5.0
[0.4.1]: https://github.com/hytfjwr/dbtl/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/hytfjwr/dbtl/compare/v0.3.2...v0.4.0
[0.3.2]: https://github.com/hytfjwr/dbtl/compare/v0.3.1...v0.3.2
[0.3.1]: https://github.com/hytfjwr/dbtl/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/hytfjwr/dbtl/compare/v0.2.3...v0.3.0
[0.2.3]: https://github.com/hytfjwr/dbtl/compare/v0.2.2...v0.2.3
[0.2.2]: https://github.com/hytfjwr/dbtl/compare/v0.2.1...v0.2.2
[0.2.1]: https://github.com/hytfjwr/dbtl/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/hytfjwr/dbtl/compare/v0.1.3...v0.2.0
[0.1.3]: https://github.com/hytfjwr/dbtl/compare/v0.1.2...v0.1.3
[0.1.2]: https://github.com/hytfjwr/dbtl/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/hytfjwr/dbtl/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/hytfjwr/dbtl/releases/tag/v0.1.0
