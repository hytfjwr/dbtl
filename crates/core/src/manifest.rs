//! The dbt `manifest.json` wire types: the minimal subset of the manifest
//! schema this tool reads, plus the disk loader. Both the real-manifest path
//! (`load_manifest`) and the no-compile source loader ([`crate::source`], which
//! SYNTHESIZES a [`RawManifest`] of this exact shape) feed these types into
//! [`Dag::build`](crate::Dag::build) — so nothing downstream knows which mode
//! produced the data.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// `config` sub-object of a node (only the fields we surface).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct RawConfig {
    #[serde(default)]
    pub materialized: Option<String>,
    /// The declared `unique_key` — dbt keeps the declared shape on the wire:
    /// a bare string for `unique_key: id`, an array for
    /// `unique_key: [a, b]`. Left as a `Value` here; `Dag::build` normalizes
    /// both spellings to `Vec<String>` (empty = unconfigured).
    #[serde(default)]
    pub unique_key: Option<serde_json::Value>,
    /// `config.incremental_strategy` — `append` / `merge` / `delete+insert` /
    /// `insert_overwrite` / `microbatch`. `None` when undeclared (dbt picks
    /// the adapter default at run time and records `null` on the wire).
    #[serde(default)]
    pub incremental_strategy: Option<String>,
}

/// `depends_on` sub-object of a node (the node refs it points at). `macros`
/// carries the macro unique_ids (`macro.<project>.<name>`) the node's compiled
/// SQL calls — present on real manifests, empty on synthesized source ones.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct RawDependsOn {
    #[serde(default)]
    pub nodes: Vec<String>,
    #[serde(default)]
    pub macros: Vec<String>,
}

/// The per-node counts [`RawManifest::unresolved_adjacent`] carries —
/// adjacency a synthesized source-mode graph cannot prove.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UnresolvedAdjacent {
    /// Parents the node may have beyond what `parent_map` shows — an
    /// unresolved macro call that could have produced them.
    pub parents: usize,
    /// Children the node may have beyond what `child_map` shows — an
    /// unresolved macro call whose literal argument names this source
    /// table.
    pub children: usize,
}

/// The name universe a `ref()`/`source()` call site resolves against,
/// captured pre-prune: every name the load could see across the root
/// project AND installed packages, plus the names it deliberately can't
/// judge (versioned families, cross-project refs) and the reason a
/// missing name may still be real (declared-but-uninstalled packages).
/// `unresolved_references` reads it through [`Dag::ref_scope`](crate::Dag)
/// to tell a call pointing at nothing (a typo dbt fails on) from a call
/// the load simply can't disprove.
///
/// A real manifest derives the scope from its own maps in `Dag::build`
/// (a valid parse leaves no gaps to record); a synthesized source-mode
/// manifest carries the loader's recording via
/// [`RawManifest::ref_scope`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RefScope {
    /// `ref()` targets — `name -> packages containing it` — every
    /// refable name across every package the load could see. A one-arg
    /// `ref('x')` matches on name alone (the loader's name-index
    /// approximation); a two-arg `ref('pkg', 'x')` must hit the pair.
    /// `HashMap` on purpose: this is the per-node lookup the scope build
    /// hammers, and nothing ever iterates it (findings key on the call,
    /// not the map).
    pub refs: HashMap<String, BTreeSet<String>>,
    /// The `v=`/`version=` arg a `ref('x', v=2)` can pin — `(package,
    /// name, normalized version)` tuples from `model.<pkg>.<name>.<v>`
    /// uids. Source mode synthesizes the same `.<v>` uids from its
    /// `versions:` declarations, so both modes record the set the same
    /// way; `None` stays the "version args unjudgeable" marker a loader
    /// that can't see version uids would set.
    pub versions: Option<BTreeSet<(String, String, String)>>,
    /// Declared `source()` targets `(source, table)` across every
    /// package the load could see.
    pub sources: BTreeSet<(String, String)>,
    /// `ref`-able names parked under `disabled` — `name -> {every parked
    /// target}` — so a ref to one flags as a reference to a disabled node,
    /// not as an unresolved name. The whole set is recorded: a same-name
    /// collision (`model.p.x` + `seed.q.x`) never collapses first-wins, so
    /// `manifest.disabled`'s `HashMap` order can't leak into a verdict.
    /// A call matches a member: `ref('pkg','x')` only `pkg` members, a
    /// `v=` pin only the recorded version, a bare `ref('x')` any member —
    /// and ONLY once resolution fails, since an enabled same-name target
    /// answers where the parked one can't.
    pub disabled_refs: BTreeMap<String, BTreeSet<DisabledRef>>,
    /// Disabled `source()` targets `(source, table)` — same split.
    pub disabled_sources: BTreeSet<(String, String)>,
    /// Names counted as resolved without a node — the spellings source
    /// mode can't disprove (`versions:`/`defined_in:` declarations,
    /// `<name>_v<N>` file families it never binds). Empty in manifest
    /// mode (real nodes carry every answer).
    pub assumed: BTreeSet<String>,
    /// `dependencies.yml` `projects:` names — a two-arg `ref` naming one
    /// is a cross-project call that never lands in `dbt_packages/`, so
    /// it's never judged.
    pub projects: BTreeSet<String>,
    /// Declared `packages:` entries with no matching install under
    /// `dbt_packages/`. When >0, a name absent from every set above may
    /// live in a package that was never installed — unresolved verdicts
    /// are counted (and surfaced once as a warning) instead of flagged.
    pub uninstalled_packages: usize,
}

impl RefScope {
    /// [`ref_owner`] over this scope — the caller-package membership
    /// `home` is just this union table's `caller` entry.
    pub(crate) fn ref_owner<'a>(
        &'a self,
        caller: &str,
        package: Option<&'a str>,
        name: &str,
    ) -> RefVerdict<'a> {
        ref_owner(
            caller,
            package,
            name,
            self.refs
                .get(name)
                .is_some_and(|pkgs| pkgs.contains(caller)),
            &self.refs,
            &self.projects,
        )
    }
}

/// Where a `ref(name)`/`ref(package, name)` call's target sits relative
/// to the caller's own graph — the ONE package-scope judgment the source
/// loader's edge passes and the lint side's call checks share. The
/// `v=`/`version=` pin is not part of this verdict: a `Local` caller
/// continues to its own name-index/versioned-family lookup, and a
/// package's version table isn't recorded (a `Foreign` call matches on
/// name alone).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RefVerdict<'a> {
    /// The caller's own package owns `name` — a kept-graph node may
    /// carry the edge.
    Local,
    /// The named out-of-scope package owns it — `ref('pkg', 'x')`
    /// naming an installed `dbt_packages/` member, or `pkg` a
    /// `projects:`-declared mesh name (real but never lands in
    /// `dbt_packages/`).
    Foreign(&'a str),
    /// A bare `ref` landing on owners that are ALL out of the caller's
    /// package — the whole owner set, so a consumer matching uids asks
    /// membership rather than trusting one pick. dbt resolves this
    /// shape to the package's node even with no package arg; the kept
    /// graph just can't show it.
    ForeignAny(&'a BTreeSet<String>),
    /// No package the load saw owns `name` — dbt's "depends on a node
    /// named 'x' in package or project 'y' which was not found" error.
    Missing,
}

/// The [`RefVerdict`] for `ref(name[, package])` called from package
/// `caller`. `home` is whether the caller's package owns `name` (the
/// source loader's name index answers it — a parked name still resolves
/// its edge); `package_names` is the `name -> owning packages` table
/// ([`RefScope::refs`], or the installed-package side alone when the
/// caller checks `home` against its own index); `projects` the
/// `dependencies.yml`/`packages.yml` `projects:` mesh names.
pub(crate) fn ref_owner<'a>(
    caller: &str,
    package: Option<&'a str>,
    name: &str,
    home: bool,
    package_names: &'a HashMap<String, BTreeSet<String>>,
    projects: &BTreeSet<String>,
) -> RefVerdict<'a> {
    match package {
        // An explicit package scopes the lookup outright — the caller's
        // own name answers it, an installed package's name is real but
        // out-of-scope, a `projects:` mesh name is real but never lands
        // in `dbt_packages/`. Anything else is dbt's parse error: no
        // node named `name` in package `p`. A same-named node in the
        // caller's package NEVER substitutes — `ref('other', 'x')` is
        // not `ref('x')`.
        Some(p) if p == caller => {
            if home {
                RefVerdict::Local
            } else {
                RefVerdict::Missing
            }
        }
        Some(p) => {
            if package_names.get(name).is_some_and(|pkgs| pkgs.contains(p)) || projects.contains(p)
            {
                RefVerdict::Foreign(p)
            } else {
                RefVerdict::Missing
            }
        }
        // A bare `ref`: the caller's own name wins (dbt's same-project
        // first); a name only out-of-scope packages own still resolves —
        // outside the kept graph either way.
        None => {
            if home {
                RefVerdict::Local
            } else {
                match package_names.get(name) {
                    Some(pkgs) if !pkgs.is_empty() => RefVerdict::ForeignAny(pkgs),
                    _ => RefVerdict::Missing,
                }
            }
        }
    }
}

/// One parked `disabled` node's identity under a shared name.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct DisabledRef {
    /// The parked uid's package (uid segment 1).
    pub package: String,
    /// Its resource type (`model`/`seed`/`snapshot`/`analysis`).
    pub kind: String,
    /// The `.vN` uid segment, normalized (`v2` → `2`), when the parked
    /// uid is a versioned model — `None` for unversioned uids, so a `v=`
    /// pin can tell "disabled version" from "no such version".
    pub version: Option<String>,
}

/// dbt writes a version as the declared `v:` value VERBATIM — a JSON number
/// for `v: 1` (`"version": 1`), a JSON string for `v: beta`
/// (`"version": "beta"`). Both spellings land here as the version's display
/// string (`serde_json`'s `Number::to_string` keeps the declared form —
/// `1` stays `1`, `1.5` stays `1.5`). Any other shape reads as absent — a
/// malformed version field can't fail a whole manifest parse (exclusion is
/// never a parse failure).
fn de_version<'de, D>(deserializer: D) -> std::result::Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(
        Option::<serde_json::Value>::deserialize(deserializer)?.and_then(|v| match v {
            serde_json::Value::String(s) => Some(s),
            serde_json::Value::Number(n) => Some(n.to_string()),
            _ => None,
        }),
    )
}

/// `test_metadata` sub-object of a generic test node (`name` is the test kind:
/// `unique`, `not_null`, `relationships`, …). Absent for singular tests.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct RawTestMetadata {
    #[serde(default)]
    pub name: Option<String>,
    /// The test's rendered keyword args (`to`, `field`, `values`, …). Only
    /// `field` is consumed today — a `relationships` test's referenced column;
    /// the rest rides along verbatim so source mode can fill the same shape.
    /// `Option` (not a defaulted map) because dbt writes an explicit
    /// `"kwargs": null` for tests declared with no args.
    #[serde(default)]
    pub kwargs: Option<serde_json::Map<String, serde_json::Value>>,
}

/// A single node in the parsed manifest (`nodes` entry).
///
/// Only the subset of fields we surface is typed; unknown fields are ignored.
/// Every node must deserialize (exclusion happens *after* parsing), so anything
/// not guaranteed across all resource types is optional. `Default` is derived so
/// the unit-test literals can use `..Default::default()` and never churn again as
/// fields are added. `columns` keeps dbt definition order via `serde_json`'s
/// `preserve_order` (its `Map` is then an `IndexMap`).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct RawNode {
    pub name: String,
    pub resource_type: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub original_file_path: Option<String>,
    /// `patch_path` — the `.yml` properties file this node's docs/config were
    /// declared in (`<package>://<project-relative path>` on the wire, e.g.
    /// `sample://models/schema.yml`; `null` when nothing patches the node).
    /// `Dag::build` strips the scheme so it is comparable with the
    /// `original_file_path` convention.
    #[serde(default)]
    pub patch_path: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub config: RawConfig,
    #[serde(default)]
    pub columns: serde_json::Map<String, serde_json::Value>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub schema: Option<String>,
    #[serde(default)]
    pub database: Option<String>,
    /// The dbt package that DEFINED this node (`my_project`, `dbt_utils`, …).
    /// Real manifests always set it; source-synthesized nodes leave it `None`
    /// (they're all local — the uid's project segment already names them).
    #[serde(default)]
    pub package_name: Option<String>,
    // --- test-only fields (captured pre-prune for the tests side map) ---
    #[serde(default)]
    pub test_metadata: Option<RawTestMetadata>,
    #[serde(default)]
    pub attached_node: Option<String>,
    #[serde(default)]
    pub column_name: Option<String>,
    #[serde(default)]
    pub depends_on: RawDependsOn,
    /// The node's raw (uncompiled) SQL — the real dbt manifest field name (v12
    /// nodes carry it). `#[serde(default)]` + `Option` so test literals using
    /// `..Default::default()` never churn; sources/seeds carry none.
    #[serde(default)]
    pub raw_code: Option<String>,
    /// The node's compiled (Jinja-expanded) SQL — only present when the
    /// manifest was written BY `dbt compile`/`build`/`run` (a `dbt parse`
    /// manifest leaves it null). `#[serde(default)]` like `raw_code`; the
    /// `target/compiled/` files are the fallback for every parse-produced
    /// manifest.
    #[serde(default)]
    pub compiled_code: Option<String>,
    // --- governance fields (dbt model access controls) ---
    /// `private`/`protected`/`public` — who may `ref()` this model.
    #[serde(default)]
    pub access: Option<String>,
    /// The model group it belongs to (a `groups:` entry in the project).
    #[serde(default)]
    pub group: Option<String>,
    /// `contract: {enforced: true}` — the model's declared columns are the
    /// enforced warehouse contract.
    #[serde(default)]
    pub contract: Option<RawContract>,
    /// The model's `language` — `"sql"` for every node dbt builds from .sql
    /// (models AND snapshots); python models record `"python"`. `null` on
    /// seeds and non-buildable nodes.
    #[serde(default)]
    pub language: Option<String>,
    /// `deprecation_date` — when the model stops being supported. dbt writes
    /// a timezone-bearing ISO timestamp (`2026-12-01T00:00:00+09:00`) parsed
    /// from the date the schema file declared; kept as the raw string — this
    /// tool surfaces it, never interprets it.
    #[serde(default)]
    pub deprecation_date: Option<String>,
    /// The model-level `constraints:` list — `{type, name, expression,
    /// warn_unenforced, warn_unsupported, to, to_columns, columns}`. Empty on
    /// real manifests when undeclared (dbt writes `[]`, not `null`); column-
    /// level constraints live inside `columns` entries instead.
    #[serde(default)]
    pub constraints: Vec<RawConstraint>,
    /// The version this node IS (for `versions:`-ed models) — `v1`, `2`, …
    /// The wire type is the declared `v:` value: a JSON number for `v: 1`,
    /// a JSON string for `v: beta` (deserialized by `de_version`).
    #[serde(default, deserialize_with = "de_version")]
    pub version: Option<String>,
    /// The newest version's name when this node is versioned — the same
    /// number-or-string wire shape as [`version`](RawNode::version).
    #[serde(default, deserialize_with = "de_version")]
    pub latest_version: Option<String>,
    /// The node's `meta` dictionary (owner / domain / arbitrary key-values).
    /// Real manifests mirror the merged result at the node top level (it equals
    /// `config.meta`), so only this field is read. Values are arbitrary JSON —
    /// kept raw here and stringified for display by [`crate::Dag::build`].
    #[serde(default)]
    pub meta: serde_json::Map<String, serde_json::Value>,
    /// The node's warehouse relation name — dbt's effective `alias` (the
    /// `config(alias=…)` override or `generate_alias_name` result; `name`
    /// when unconfigured). Real manifests always record it; CLL uses it to
    /// match `FROM "db"."schema"."<alias>"` in compiled SQL — matching `name`
    /// alone misses roughly a third of relations on alias-heavy projects.
    #[serde(default)]
    pub alias: Option<String>,
    /// The `semantic_models:` entries that consume this node — source-mode
    /// ONLY: a real manifest records those consumers as `semantic_model`
    /// nodes plus edges, but the source loader synthesizes neither and
    /// still needs the "the semantic layer reads this" signal, so it fills
    /// this synthesized channel from each entry's `model: ref()` instead.
    /// `#[serde(skip)]` keeps it off the wire entirely (a real manifest
    /// can't carry it, a serialized one never writes it); `Dag::build`
    /// merges it with the same names it derives from `semantic_models`
    /// records, so both modes answer identically.
    #[serde(skip)]
    pub semantic_dependents: Vec<String>,
}

/// `contract` sub-object: whether `enforced` is on (the declared column list
/// becomes the actual warehouse schema).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct RawContract {
    #[serde(default)]
    pub enforced: bool,
}

/// One `constraints:` entry (model- or column-level — the same wire shape;
/// `columns` exists only on the model level, `to`/`to_columns` only on
/// `foreign_key`). dbt fills `warn_unenforced`/`warn_unsupported` per
/// adapter; they ride along for completeness but the domain keeps only the
/// declarative fields.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct RawConstraint {
    /// `primary_key` / `not_null` / `foreign_key` / `unique` / `check` /
    /// `custom`. `type` is a Rust keyword, hence the rename.
    #[serde(rename = "type", default)]
    pub constraint_type: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub expression: Option<String>,
    /// A `foreign_key` constraint's target: the referenced model's `name` or
    /// a `ref('x')`/`source('a','b')` expression.
    #[serde(default)]
    pub to: Option<String>,
    /// The referenced columns for `foreign_key`. `Option` (not a defaulted
    /// vec): dbt writes `null` on kinds that don't carry the key.
    #[serde(default)]
    pub to_columns: Option<Vec<String>>,
    /// The model columns the constraint covers (model-level only — a
    /// column-level entry's constraint applies to its own column, so dbt
    /// writes `null` there).
    #[serde(default)]
    pub columns: Option<Vec<String>>,
}

/// A single source in the parsed manifest (`sources` entry).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct RawSource {
    pub name: String,
    pub resource_type: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub original_file_path: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub columns: serde_json::Map<String, serde_json::Value>,
    #[serde(default)]
    pub schema: Option<String>,
    #[serde(default)]
    pub database: Option<String>,
    /// The dbt package that declared this source (`package_name` in the
    /// manifest; `None` for synthesized source-mode nodes).
    #[serde(default)]
    pub package_name: Option<String>,
    /// The source's merged `meta` dictionary (source-level `meta:` cascades to
    /// every table; a table-level `meta:` overrides it per key).
    #[serde(default)]
    pub meta: serde_json::Map<String, serde_json::Value>,
    /// The source TABLE's warehouse name — schema.yml's `identifier:`
    /// override (`name` when unconfigured). CLL matches `FROM <identifier>`
    /// against it the same way [`RawNode::alias`] covers models.
    #[serde(default)]
    pub identifier: Option<String>,
    /// `loaded_at_field` — the timestamp column freshness is measured
    /// against (table-level overrides the source-level declaration; a table's
    /// explicit `null` clears the inherited value, so the wire value is the
    /// already-resolved effective one).
    #[serde(default)]
    pub loaded_at_field: Option<String>,
    /// `tags` — dbt accumulates every tag channel rather than overriding:
    /// the `config.tags` of the source then the table, then the top-level
    /// `tags:` of the TABLE then the source (verified on 1.12.6 — a table's
    /// own tags precede the inherited source tags on the wire). The wire
    /// value is the resolved union, in that order.
    #[serde(default)]
    pub tags: Vec<String>,
    /// The tool that loads this table (`loader:` — source-level only; dbt
    /// ignores it on tables and in `dbt_project.yml`). dbt writes `""` when
    /// unconfigured.
    #[serde(default)]
    pub loader: Option<String>,
    /// The resolved `freshness` block: `warn_after`/`error_after` merged per
    /// threshold (table > source > `dbt_project.yml` `+freshness`). `null`
    /// when nothing configures it — including a table's explicit
    /// `freshness: null`, which clears inherited thresholds. `filter` is out
    /// of scope and ignored.
    #[serde(default)]
    pub freshness: Option<RawFreshness>,
}

/// `freshness` sub-object of a source: the two thresholds dbt compares a
/// table's `loaded_at_field` against. Each threshold is optional; a threshold
/// object whose `count` is null is effectively absent (dbt writes
/// `{"count": null, "period": null}` for the unset side).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct RawFreshness {
    #[serde(default)]
    pub warn_after: Option<RawFreshnessThreshold>,
    #[serde(default)]
    pub error_after: Option<RawFreshnessThreshold>,
}

/// One freshness threshold (`{count: 12, period: hour}`). `count` may be null
/// even when the object is present; a null count carries no signal.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct RawFreshnessThreshold {
    #[serde(default)]
    pub count: Option<i64>,
    #[serde(default)]
    pub period: Option<String>,
}

/// `config` sub-object of an exposure. `group` lives ONLY here on the wire
/// (the exposure's top-level `group` stays null — verified on 1.12.6) and
/// `tags` repeats the top-level list verbatim.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct RawExposureConfig {
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub group: Option<String>,
}

/// `owner` sub-object of an exposure. dbt requires at least one of name/email,
/// but both stay optional here (exclusion is never a parse failure).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct RawExposureOwner {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
}

/// A single exposure in the parsed manifest (`exposures` entry): a declared
/// downstream consumer (dashboard / notebook / application / …). Exposures are
/// pure leaves — they have `depends_on` parents and never children — so the
/// DAG keeps them as terminator nodes.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct RawExposure {
    pub name: String,
    /// The exposure kind (`dashboard`, `notebook`, `analysis`, `ml`,
    /// `application`). `type` is a Rust keyword, hence the rename.
    #[serde(rename = "type", default)]
    pub exposure_type: Option<String>,
    #[serde(default)]
    pub owner: RawExposureOwner,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub original_file_path: Option<String>,
    /// The nodes this exposure consumes. Used as an adjacency source alongside
    /// the manifest's `parent_map`/`child_map` (deduplicated in `Dag::build`),
    /// so a synthesized manifest (source mode) only needs to fill this.
    #[serde(default)]
    pub depends_on: RawDependsOn,
    /// The exposure's `meta` dictionary. Real manifests record the merged
    /// result at the exposure top level — the YAML entry's `meta:` with its
    /// `config: meta:` overlaid per key — so only this field is read.
    #[serde(default)]
    pub meta: serde_json::Map<String, serde_json::Value>,
    /// The exposure's tag list. Unlike models, an exposure's top-level
    /// `tags:` DOES apply: with `config.tags` declared the wire list is
    /// `config.tags` then `tags:`; without it, `tags:` then the
    /// `exposures:` tree's `+tags` (verified on 1.12.6).
    #[serde(default)]
    pub tags: Vec<String>,
    /// The exposure's `config` sub-object — carries `group` (the wire's
    /// only group home) and a `tags` copy identical to the top-level list.
    #[serde(default)]
    pub config: RawExposureConfig,
}

/// A semantic-layer resource (`semantic_models` / `metrics` / `saved_queries`)
/// — like an exposure, a declared downstream consumer that only ever gains
/// parents, so it joins the DAG as a terminator node. `resource_type` comes
/// from which manifest map it arrived in (not a field on the wire).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct RawSemanticResource {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub original_file_path: Option<String>,
    #[serde(default)]
    pub depends_on: RawDependsOn,
}

/// A dbt unit test (`unit_tests` entry, dbt ≥1.8): attached to ONE model via
/// its `model` field (the manifest key's last uid segment).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct RawUnitTest {
    /// `#[serde(default)]`: real manifests always carry `name`, but it is the
    /// only required field on a map whose shape already diverged once between
    /// engines (dbt-core #15900) — a missing name must not fail the whole
    /// manifest parse, it just yields a nameless `TestInfo`.
    #[serde(default)]
    pub name: String,
    /// The model name this unit test is declared on.
    #[serde(default)]
    pub model: Option<String>,
    /// The exact model uid the test runs against — `model.<pkg>.<name>[.v<N>]`.
    /// A version-filtered test (`versions: include:`) names ITS versioned uid
    /// here, which pins the target better than the `model:` name alone when
    /// several versions of the model exist.
    #[serde(default)]
    pub depends_on: RawDependsOn,
    /// The version this test targets (from the `versions: include:` filter) —
    /// the same number-or-string wire shape as [`RawNode::version`].
    #[serde(default, deserialize_with = "de_version")]
    pub version: Option<String>,
    /// The `given:` inputs (each a `ref`/`source` table plus its rows) — the
    /// count and inline row counts are surfaced in the structure modal.
    #[serde(default)]
    pub given: Vec<RawUnitTestIo>,
    /// The `expect:` output rows the test asserts.
    #[serde(default)]
    pub expect: Option<RawUnitTestIo>,
}

/// One `given:`/`expect:` entry of a unit test. Only `rows` is surfaced: an
/// inline `rows:` list is countable from the manifest, while a `fixture:`
/// reference or a `format: sql` string `rows:` payload is not (a SQL query
/// string stays a string — counting it would invent a number).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct RawUnitTestIo {
    /// The `input:` reference for `given:` entries (`ref('x')` /
    /// `source('a','b')` as a string). Kept raw — display doesn't resolve it.
    #[serde(default)]
    pub input: Option<String>,
    /// The row payload's `format:` (`dict`/`csv`/`sql`). Read on the
    /// source-synthesis path to tell a CSV block (dbt parses it into a
    /// row list at parse time — countable) from a `sql` query string
    /// (which stays a string — uncountable).
    #[serde(default)]
    pub format: Option<String>,
    /// The inline `rows:` payload: a JSON array for row-dict fixtures
    /// (and for `format: csv`, which dbt parses into dicts), a string
    /// for `format: sql`. Counted only when it is an array.
    #[serde(default)]
    pub rows: Option<serde_json::Value>,
}

/// A single macro in the parsed manifest (`macros` entry). Only the fields the
/// diff needs: `macro_sql` is the surface a shared-macro change moves, and
/// `depends_on.macros` is the macro→macro call graph for transitive impact.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct RawMacro {
    pub name: String,
    /// The complete `{% … %}…{% end… %}` block (dbt's `full_block`) —
    /// the real dbt manifest field name (v12); source mode stores the
    /// same slice so the diff compares one surface.
    #[serde(default)]
    pub macro_sql: Option<String>,
    /// The `{% macro %}` signature's declared parameters — the real dbt
    /// manifest field name (v12). The per-tag withholding's body scan
    /// reads the names to tell a `{{ param }}` reference (bound at the
    /// call site) from an unprovable body part.
    #[serde(default)]
    pub arguments: Vec<RawMacroArgument>,
    #[serde(default)]
    pub depends_on: RawDependsOn,
}

/// One entry of a manifest macro's `arguments` list — the parameter's
/// declared name (`type`/`description` ride the wire but nothing reads
/// them).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct RawMacroArgument {
    #[serde(default)]
    pub name: String,
}

/// A `docs` entry (`doc.<pkg>.<name>` — a `{% docs %}` block rendered at
/// parse time). Only the fields the project-overview intake reads; the rest
/// of the wire shape is ignored like everywhere else (no
/// `deny_unknown_fields`).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct RawDoc {
    /// The block's `{% docs <name> %}` name (`__overview__` is the project
    /// overview dbt renders atop its own docs index).
    #[serde(default)]
    pub name: String,
    /// The package that declared the block — `dbt` ships a boilerplate
    /// `doc.dbt.__overview__` in every manifest, so the package segment is
    /// what distinguishes the project's own overview from an installed
    /// package's.
    #[serde(default)]
    pub package_name: Option<String>,
    /// The rendered block body — dbt expands `doc()` refs at parse time, so
    /// this is display-ready text.
    #[serde(default)]
    pub block_contents: String,
}

/// `metadata` sub-object of the manifest. Only the fields we surface:
/// `project_name` is the ROOT project's name as dbt recorded it (dbt ≥1.6) —
/// the authoritative answer to "which package owns this graph", immune to
/// installed packages whose names happen to sort first in `unique_id`s.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct RawMetadata {
    #[serde(default)]
    pub project_name: Option<String>,
    /// The adapter the manifest was compiled against (`duckdb`, `redshift`,
    /// `snowflake`, …) — `metadata.adapter_type` in real manifests. CLL picks
    /// its SQL dialect from it; source mode leaves it `None` (profiles.yml is
    /// deliberately out of scope) and the `--sql-dialect` override fills in.
    #[serde(default)]
    pub adapter_type: Option<String>,
}

/// Minimal subset of the dbt manifest we care about.
///
/// `deny_unknown_fields` is intentionally NOT set: the v12 schema has many
/// fields we don't model, and they must be ignored.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RawManifest {
    /// `#[serde(default)]`: real dbt manifests always carry a `metadata`
    /// object (though `project_name` exists in it only since dbt 1.6) — this
    /// guard is for manifests that omit the object entirely (minimal or
    /// hand-built ones). Either way `Dag::build` falls back to inferring the
    /// project name from node `unique_id`s.
    #[serde(default)]
    pub metadata: RawMetadata,
    pub nodes: HashMap<String, RawNode>,
    pub sources: HashMap<String, RawSource>,
    /// `#[serde(default)]`: pre-exposure fixtures (and minimal hand-built
    /// manifests) omit the key entirely.
    #[serde(default)]
    pub exposures: HashMap<String, RawExposure>,
    /// `#[serde(default)]`: manifests before the macros key existed (and
    /// minimal hand-built manifests) omit it — an absent map disables
    /// macro-diff detection rather than inventing one. A synthesized
    /// source-mode manifest DOES fill it, with the root project's
    /// `{% macro %}` definitions — the one record shape source can parse.
    #[serde(default)]
    pub macros: HashMap<String, RawMacro>,
    /// The `disabled` map dbt writes — nodes an `enabled: false` parked
    /// instead of compiling. Read for KEYS ONLY (`model.<pkg>.<name>` /
    /// `source.<pkg>.<src>.<tbl>` uids): a `ref()`/`source()` pointing at a
    /// parked name fails the parse just like a missing one, so
    /// `unresolved_references` reports it under its own wording. The
    /// deserializer accepts the dict shape dbt writes today AND the
    /// older list-of-uid/nodes shapes — a parked-node payload is never
    /// read, so nothing about it may fail a manifest parse.
    #[serde(default, deserialize_with = "de_disabled")]
    pub disabled: HashMap<String, serde_json::Value>,
    /// Semantic layer (dbt ≥1.6): all three resource kinds are downstream-only
    /// terminators, so one raw type serves all three maps.
    #[serde(default)]
    pub semantic_models: HashMap<String, RawSemanticResource>,
    #[serde(default)]
    pub metrics: HashMap<String, RawSemanticResource>,
    #[serde(default)]
    pub saved_queries: HashMap<String, RawSemanticResource>,
    /// dbt ≥1.8 unit tests — excluded from the DAG like schema tests; captured
    /// into the per-model `tests` side map instead.
    #[serde(default)]
    pub unit_tests: HashMap<String, RawUnitTest>,
    /// dbt Fusion UDFs (`function.<pkg>.<name>`, a top-level `functions` map
    /// distinct from `nodes`). Read only to COUNT them — a non-empty map
    /// yields a "not displayed" load warning
    /// ([`load_dag_with_warnings`](crate::load_dag_with_warnings)) so UDFs
    /// never drop silently; `Value` keeps the parse shape-tolerant.
    #[serde(default)]
    pub functions: HashMap<String, serde_json::Value>,
    /// `#[serde(default)]`: the `docs` map (`doc.<pkg>.<name>` — rendered
    /// `{% docs %}` blocks). Only `__overview__` is consumed — the root
    /// project's own entry feeds [`Dag::overview`](crate::Dag::overview);
    /// every other block stays unread (installed packages' blocks and dbt's
    /// boilerplate included). Manifests without a `docs` key simply yield no
    /// overview.
    #[serde(default)]
    pub docs: HashMap<String, RawDoc>,
    pub parent_map: HashMap<String, Vec<String>>,
    pub child_map: HashMap<String, Vec<String>>,
    /// SOURCE-MODE ONLY: per-node counts of adjacency the synthesized
    /// graph cannot prove — a `ref()`/`source()` inside a project macro
    /// whose arguments didn't reduce to literals, a `pkg.macro()` call
    /// (installed `dbt_packages/` SQL is deliberately never read), or an
    /// `adapter.dispatch` of an unresolvable name. A real manifest never
    /// carries it — dbt executes those calls at parse and writes
    /// `depends_on` — so `#[serde(skip)]` keeps it off the wire entirely
    /// (absent-on-read, never serialized). `Dag::build` folds it into
    /// `pruned_adjacent`, the same "unprovable adjacency" record a
    /// package-scope prune writes, so the degree-judging lint rules
    /// under-report identically whether the gap came from a package
    /// prune or an unseen macro.
    #[serde(skip)]
    pub unresolved_adjacent: HashMap<String, UnresolvedAdjacent>,
    /// SOURCE-MODE ONLY: uids whose `enabled` declaration could not be
    /// evaluated from source — a `config(enabled=…)`/`config.enabled:`/
    /// `+enabled` expression only dbt's render could decide (a macro
    /// call, an unresolvable `var()`). A real manifest never carries it:
    /// dbt hard-errors on the expression instead of keeping the node.
    /// `#[serde(skip)]` like `unresolved_adjacent` — source mode keeps
    /// the node provisionally (a guess could drop a live one) but marks
    /// it so every lint claim that assumes its existence or its edges is
    /// suppressed. `BTreeSet` keeps the uid order deterministic.
    #[serde(skip)]
    pub enabled_unverifiable: BTreeSet<String>,
    /// SOURCE-MODE ONLY: the name universe `ref()`/`source()` calls
    /// resolve against — the loader's own name index widened with the
    /// installed `dbt_packages/` name tables, the versioned families it
    /// can't synthesize, the `dependencies.yml` `projects:` it can't
    /// see, the parked `enabled: false` names it dropped, and the count
    /// of declared-but-uninstalled packages that could still own a
    /// missing name. `#[serde(skip)]` like `unresolved_adjacent`: a real
    /// manifest never carries it (`Dag::build` derives the scope from
    /// the manifest's own maps instead — including `disabled`). Same
    /// round-trip caveat: a serialized+reparsed synthesized manifest
    /// loses the source-mode scope and derives the manifest-mode one
    /// (`versions: Some(…)` judges pins the source load skipped).
    #[serde(skip)]
    pub ref_scope: Option<RefScope>,
}

/// `disabled`'s reader: only the uids are ever used, so every wire shape
/// dbt has written lands as the same key set — today's
/// `{uid: node}` dict, older `[uid]`/`[{unique_id: uid}]` lists. Anything
/// else reads as empty; a `disabled` payload can never fail a manifest
/// parse.
fn de_disabled<'de, D>(
    deserializer: D,
) -> std::result::Result<HashMap<String, serde_json::Value>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::Object(map) => map.into_iter().collect(),
        serde_json::Value::Array(items) => items
            .into_iter()
            .filter_map(|v| {
                let uid = match &v {
                    serde_json::Value::String(s) => Some(s.clone()),
                    serde_json::Value::Object(o) => o
                        .get("unique_id")
                        .and_then(|u| u.as_str())
                        .map(str::to_string),
                    _ => None,
                }?;
                Some((uid, serde_json::Value::Null))
            })
            .collect(),
        _ => HashMap::new(),
    })
}

/// The JSON-parse failure wording both manifest loaders share: the file
/// loader appends the path it read, the in-memory loader stops at the bare
/// phrase (no file exists to name).
const PARSE_MANIFEST_ERR: &str = "failed to parse manifest JSON";

/// The largest `manifest.json` [`load_manifest`] reads: 2 GiB. Real
/// large projects produce manifests in the hundreds of MB (a 10,000-model
/// `cargo xtask synth` project is ~30 MB; real nodes carry far more text),
/// so this leaves generous headroom while stopping a wrong path (a disk
/// image, `/dev/zero`) before it exhausts memory — parsing holds the text
/// and the parsed tree at once, several times the file's size.
const MAX_MANIFEST_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Read and parse a manifest from disk.
///
/// Returns `Err` (never panics) when the file is missing, larger than
/// 2 GiB, or the contents are not valid JSON / do not match the expected
/// manifest shape. The error message names the cause (file read, size, or
/// JSON parse).
pub fn load_manifest<P: AsRef<Path>>(path: P) -> Result<RawManifest> {
    let path = path.as_ref();
    let contents = read_manifest_text(path, MAX_MANIFEST_BYTES)?;
    let manifest: RawManifest = serde_json::from_str(&contents)
        .with_context(|| format!("{PARSE_MANIFEST_ERR}: {}", path.display()))?;
    Ok(manifest)
}

/// The manifest file's text, refused past `limit` bytes. The size is checked
/// on the opened file before reading, and the read itself stops one byte
/// past `limit`, so a file that grows mid-read (or a device that reports no
/// size) can't slip past the check.
fn read_manifest_text(path: &Path, limit: u64) -> Result<String> {
    use std::io::Read;
    let read_err = || format!("failed to read manifest file: {}", path.display());
    let file = std::fs::File::open(path).with_context(read_err)?;
    let len = file.metadata().with_context(read_err)?.len();
    if len > limit {
        anyhow::bail!(
            "manifest file is too large: {} is {}, over the {} limit",
            path.display(),
            byte_size(len),
            byte_size(limit)
        );
    }
    let mut contents = String::new();
    // The metadata size sizes the buffer up front, as `fs::read_to_string`
    // would — `Take` hides it from the reader's own size hint.
    contents
        .try_reserve_exact(usize::try_from(len).unwrap_or(0))
        .with_context(read_err)?;
    file.take(limit.saturating_add(1))
        .read_to_string(&mut contents)
        .with_context(read_err)?;
    if contents.len() as u64 > limit {
        anyhow::bail!(
            "manifest file is too large: {} grew past the {} limit while being read",
            path.display(),
            byte_size(limit)
        );
    }
    Ok(contents)
}

/// `N bytes (X.Y MiB)` — exact for the error, readable at a glance.
fn byte_size(bytes: u64) -> String {
    format!(
        "{bytes} bytes ({:.1} MiB)",
        bytes as f64 / (1024.0 * 1024.0)
    )
}

/// Parse a manifest from its JSON text — the in-memory counterpart of
/// [`load_manifest`], which reads the same text from a file first and then
/// appends that path to the shared parse wording as context.
///
/// Returns `Err` (never panics) when the text is not valid JSON / does not
/// match the expected manifest shape.
pub fn parse_manifest(contents: &str) -> Result<RawManifest> {
    serde_json::from_str(contents).context(PARSE_MANIFEST_ERR)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_over_the_size_limit_is_refused_with_both_sizes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("manifest.json");
        let text = r#"{"nodes": {}, "sources": {}}"#;
        std::fs::write(&path, text).unwrap();
        let len = text.len() as u64;

        // At the limit the file reads in full.
        assert_eq!(read_manifest_text(&path, len).unwrap(), text);

        // One byte under it, the size check refuses before reading and
        // names the file, its size, and the limit.
        let err = format!("{:#}", read_manifest_text(&path, len - 1).unwrap_err());
        assert!(err.contains("manifest file is too large"), "{err}");
        assert!(err.contains(&path.display().to_string()), "{err}");
        assert!(err.contains(&format!("is {len} bytes")), "{err}");
        assert!(
            err.contains(&format!("over the {} bytes", len - 1)),
            "{err}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn manifest_read_stops_at_the_limit_when_the_size_is_unknown() {
        // A character device reports a size of 0 but never ends — only the
        // bounded read stops it.
        let err = format!(
            "{:#}",
            read_manifest_text(Path::new("/dev/zero"), 1024).unwrap_err()
        );
        assert!(err.contains("grew past the 1024 bytes"), "{err}");
    }

    #[test]
    fn missing_manifest_still_reports_a_read_failure() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing.json");
        let err = format!("{:#}", load_manifest(&path).unwrap_err());
        assert!(err.contains("failed to read manifest file"), "{err}");
    }

    #[test]
    fn version_fields_take_the_declared_value_verbatim() {
        // The real dbt 1.12 wire shapes: `v: 1` lands as a JSON NUMBER —
        // the parse failure that motivated [`de_version`] — `v: beta` as a
        // string, and `latest_version` carries whichever type its `v:`
        // declared (`2` here while a `beta` sibling exists).
        let n: RawNode = serde_json::from_str(
            r#"{"name":"m","resource_type":"model","version":1,"latest_version":2}"#,
        )
        .unwrap();
        assert_eq!(n.version.as_deref(), Some("1"));
        assert_eq!(n.latest_version.as_deref(), Some("2"));

        let n: RawNode = serde_json::from_str(
            r#"{"name":"m","resource_type":"model","version":"beta","latest_version":2}"#,
        )
        .unwrap();
        assert_eq!(n.version.as_deref(), Some("beta"));
        assert_eq!(n.latest_version.as_deref(), Some("2"));

        // `Number::to_string` keeps the declared form — dbt can't pair a
        // `v: 1.5` to a file today, but the field must survive if a future
        // dbt (or a hand-built manifest) writes it.
        let n: RawNode =
            serde_json::from_str(r#"{"name":"m","resource_type":"model","version":1.5}"#).unwrap();
        assert_eq!(n.version.as_deref(), Some("1.5"));
    }

    #[test]
    fn version_fields_absent_null_or_odd_read_as_none() {
        for json in [
            // Missing entirely, explicit null, and non-scalar shapes — none
            // may fail the whole node parse.
            r#"{"name":"m","resource_type":"model"}"#,
            r#"{"name":"m","resource_type":"model","version":null}"#,
            r#"{"name":"m","resource_type":"model","version":true,"latest_version":{"x":1}}"#,
        ] {
            let n: RawNode = serde_json::from_str(json).unwrap();
            assert_eq!(n.version, None, "{json}");
            assert_eq!(n.latest_version, None, "{json}");
        }
    }

    #[test]
    fn unit_test_carries_depends_on_and_a_typed_version() {
        // The real dbt 1.12 unit_test wire shape — `depends_on.nodes` names
        // the exact versioned uid the test targets, `version` is the
        // numeric `versions: include:` filter.
        let ut: RawUnitTest = serde_json::from_str(
            r#"{
                "name": "fct_orders_v2_keeps_rows",
                "model": "fct_orders",
                "depends_on": {"nodes": ["model.p.fct_orders.v2"]},
                "version": 2
            }"#,
        )
        .unwrap();
        assert_eq!(
            ut.depends_on.nodes,
            vec!["model.p.fct_orders.v2".to_string()]
        );
        assert_eq!(ut.version.as_deref(), Some("2"));
    }
}
