//! The `dbtl lint --fix`/`--fix-dry-run` driver — the file-facing half
//! of the fix machinery. `dbtl_core` owns the WHAT (which byte ranges a
//! fixable finding lets go, with the Jinja/mapping/overlap/re-parse
//! guards inside); this module owns the HOW: which project root
//! `original_file_path` resolves against, whether the file on disk still
//! is the text the graph was built from, the fixpoint loop that
//! re-lints a patched in-memory dag until nothing safe remains, the
//! atomic file write, and the dry-run unified diff.

use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::Path;
use std::rc::Rc;

/// The fixpoint cap. Every supported fix deletes only literal bytes —
/// the finding it resolved can't reappear — so a second round only ever
/// sees edits the first round's deletion made safe (rare). Reaching the
/// cap means the loop stopped converging; keep what applied rather than
/// spin.
const MAX_FIX_ROUNDS: usize = 8;

/// What `run_fixes` hands back to `run_lint`: the post-fix dag to re-lint
/// for the report, the file changes (applied or proposed), the count
/// of findings the accepted edits resolved, and the refused-edit list.
pub(super) struct FixOutcome {
    /// The rebuilt dag the final report lints. In-memory only — for
    /// `--fix-dry-run` it describes a state that was never on disk.
    pub dag: dbtl::Dag,
    /// Fix-specific warnings (drifted files, refused edits, edits that
    /// would introduce findings) — printed through `warn_each` beside
    /// the load/eval warnings.
    pub warnings: Vec<String>,
    /// `(project-relative file, absolute path, before, after)` — the
    /// write set for `--fix`, the diff set for `--fix-dry-run`.
    pub files: Vec<FixFile>,
    /// Findings the accepted edits resolved (`--fix`) or would resolve
    /// (`--fix-dry-run`) — pre-fix minus post-fix fixable-rule findings.
    pub fixed_findings: usize,
    /// Every edit the run refused, as `(file, rule, reason)` triples in
    /// sorted order — the report's `summary.fix_refused` and the text
    /// tally's per-file list both read this.
    pub refused: Vec<FixRefusal>,
}

/// One changed model file.
pub(super) struct FixFile {
    /// The `original_file_path` the manifest recorded (the diff's label).
    pub ofp: String,
    /// `root.join(ofp)` — where `--fix` writes.
    pub path: PathBuf,
    /// The bytes on disk when the run started (the TOCTOU check at
    /// write time re-reads against this).
    pub before: String,
    /// The post-fix text.
    pub after: String,
}

/// Everything [`run_fixes`] needs that `run_lint` already computed —
/// bundled so the driver's signature stays readable.
pub(super) struct FixRequest<'a> {
    /// The global source flags (`--source`/`--manifest`/`--project`,
    /// `--vars`, scope) — the path decision and the source-mode reload
    /// read them.
    pub src: &'a DataSourceArgs<'a>,
    /// The resolved current source — its `dag` supplies the raw/compiled
    /// text the patched rebuilds restore per node.
    pub resolved: &'a ResolvedSource,
    /// The effective lint config (post `--preset`/`--rules`) — it
    /// decides WHICH findings are fixable.
    pub cfg: &'a dbtl::LintConfig,
    /// The introduced-findings guard's config: preset + `.dbtl.yml` but
    /// NOT the `--rules` overlay, and evaluated without `--select` — the
    /// user's real lint set. Under a narrowed run a fix could introduce a
    /// finding the narrowing never evaluated; the guard must see it.
    pub guard_cfg: &'a dbtl::LintConfig,
    /// The `--diff` baseline dag, same as the report path's.
    pub base: Option<&'a dbtl::Dag>,
    /// The applied lint baseline, same as the report path's.
    pub baseline: Option<&'a dbtl::Baseline>,
    /// The resolved fail threshold — the fix rounds gate identically to
    /// the report so a fix never redefines what counts.
    pub fail_on: dbtl::FailOn,
    /// The catalog the lint resolver carries (usually `None`).
    pub catalog: &'a Option<Rc<dbtl::Catalog>>,
    /// The baseline-side SQL resolver (`--diff` only).
    pub base_sql: Option<&'a dbtl::SqlParseResolver>,
    /// The `--select` narrowing — fixes only ever touch findings the
    /// report would show.
    pub selection: Option<&'a BTreeSet<String>>,
    /// The parse dialect the lint resolver runs under.
    pub dialect: dbtl::SqlDialect,
}

/// The `(project root, RawManifest)` pair the fix rounds need: the root
/// anchors `original_file_path` resolution; the manifest is the patch
/// target `dag_from_manifest` rebuilds from (each accepted round's edits
/// rewrite `raw_code` in place of a stale `compiled_code`).
///
/// Source mode → the project dir + a fresh source parse. A
/// `<root>/target/manifest.json` → the root + the manifest re-read (the
/// parsed `Dag` can't be patched — `RawManifest` is the mutable layer).
/// A manifest anywhere else can't anchor project-relative paths — a
/// usage error naming `--source`, per the issue's root rule.
fn fix_plan(src: &DataSourceArgs) -> Result<(PathBuf, dbtl::RawManifest), CliError> {
    match source_path(src.manifest, src.source, src.project, src.diff) {
        Some(SourcePath::Project(dir)) => {
            let vars = src.cli_vars()?;
            let (manifest, _) =
                dbtl::manifest_from_source_with_warnings(&dir, vars.as_ref()).input()?;
            Ok((dir, manifest))
        }
        Some(SourcePath::Manifest(path)) => {
            let root = path
                .parent()
                .filter(|d| d.file_name().is_some_and(|n| n == "target"))
                .and_then(|d| d.parent())
                .ok_or_else(|| {
                    CliError::usage(anyhow::anyhow!(
                        "--fix needs the project root to resolve model source \
                         paths — pass `--source <project dir>` (a manifest \
                         not under <project>/target/ can't be mapped back \
                         to the files it was compiled from)"
                    ))
                })?;
            let manifest = dbtl::load_manifest(&path).input()?;
            Ok((root.to_path_buf(), manifest))
        }
        // `resolve()` already produced a dag — a source always exists.
        None => unreachable!("fix runs after a successful resolve"),
    }
}

/// `manifest` after `overlay`: `manifest_patched` rewrites `raw_code`
/// AND the patched nodes' adjacency (a deleted `{{ ref() }}` loses its
/// edge — the second return names each uid's dropped parents, which
/// the introduced-findings attribution reads), then the untouched
/// nodes re-carry the resolved dag's compiled view so the SQL rules
/// see the same text they did before the fix pass.
fn patched_manifest(
    manifest: &dbtl::RawManifest,
    overlay: &BTreeMap<String, String>,
    resolved: &ResolvedSource,
) -> (dbtl::RawManifest, BTreeMap<String, Vec<String>>) {
    let (mut m, dropped) = dbtl::manifest_patched(manifest, overlay);
    for (uid, node) in &mut m.nodes {
        if !overlay.contains_key(uid) && node.compiled_code.is_none() {
            if let Some(c) = resolved.dag.compiled_code(uid) {
                node.compiled_code = Some(c.to_string());
            }
        }
    }
    (m, dropped)
}

/// Rebuild the dag with `overlay`'s patched `raw_code`: the same
/// `dag_from_manifest` the loaders funnel through, then the same package
/// scope `resolve_source` applied.
fn patched_dag(
    manifest: &dbtl::RawManifest,
    overlay: &BTreeMap<String, String>,
    resolved: &ResolvedSource,
    scope: dbtl::PackageScope,
) -> dbtl::Dag {
    let (m, _) = patched_manifest(manifest, overlay, resolved);
    let (dag, _) = dbtl::dag_from_manifest(&m);
    scope.apply_with_warnings(dag).0
}

/// `node_file`'s verdict for one uid — the gated file to patch, a
/// refusal carrying the report's `(file, reason)` pair, or silence for
/// a node that never maps to an editable file.
enum FileGate {
    /// `(ofp, path)` — the file exists, matches the graph, and may be
    /// patched.
    Ok(String, PathBuf),
    /// `(ofp, reason)` — the file can't carry edits: the reason is the
    /// text the `--fix:` warning and the refusal list both quote.
    Refused(String, String),
    /// Nothing to say — a package-node file or a `.py` model, which the
    /// SQL rules don't flag anyway (the belt over the rule filter).
    Skip,
}

impl FileGate {
    /// The gated `(ofp, path)` pair when the verdict was `Ok` — the
    /// write set and the overlay lookup both read through it.
    fn ok(&self) -> Option<(&String, &PathBuf)> {
        match self {
            FileGate::Ok(ofp, path) => Some((ofp, path)),
            _ => None,
        }
    }
}

/// The file gate every fix runs once per node — `Ok` only when the
/// node maps to a project file whose CURRENT disk bytes are exactly
/// what the resolved graph was built from:
///
/// - package-node files (`dbt_packages/`…) and `.py` models are never
///   edited — the SQL rules don't flag them anyway, the belt over the
///   rule filter;
/// - a missing `original_file_path` or an unreadable file leaves the
///   finding alone (the unreadable case warns — a `.sql` the graph
///   says exists but the run can't open);
/// - a file that is a symlink is never edited: writing through it would
///   change a file outside the path the manifest names, and renaming
///   over it would turn the link into a regular file;
/// - a file whose directory resolves outside the project root (a
///   linked directory partway down the path) is never edited; links
///   that stay inside the project are fine;
/// - `disk bytes != the resolved dag's raw_code` means a stale manifest
///   or a file touched mid-run — never patched, warned once.
///
/// Every refusal pushes the matching `FileGate::Refused` — the caller
/// turns it into both the stderr warning and a `FixRefusal` row, so
/// the two lists can never disagree about why a file was left alone.
fn node_file(
    dag: &dbtl::Dag,
    resolved: &ResolvedSource,
    root: &Path,
    primary: Option<&str>,
    uid: &str,
    disk: &mut BTreeMap<PathBuf, Option<String>>,
) -> FileGate {
    if let (Some(node), Some(pkg)) = (dag.get(uid), primary) {
        if !dbtl::in_package(node, pkg) {
            return FileGate::Skip;
        }
    }
    let Some(ofp) = dag.detail(uid).and_then(|d| d.original_file_path.clone()) else {
        return FileGate::Skip;
    };
    if ofp.to_ascii_lowercase().ends_with(".py") {
        return FileGate::Skip;
    }
    // `ofp` is manifest-carried data — only a plain relative path may
    // join the root, or a crafted manifest could point the write outside
    // the project (the same predicate `contained_resource_paths` uses).
    if !Path::new(&ofp).components().all(|c| {
        matches!(
            c,
            std::path::Component::Normal(_) | std::path::Component::CurDir
        )
    }) {
        return FileGate::Refused(ofp, "not a project-relative path".to_string());
    }
    let path = root.join(&ofp);
    if is_symlink(&path) {
        return FileGate::Refused(ofp, SYMLINK_REFUSAL.to_string());
    }
    let on_disk = disk
        .entry(path.clone())
        .or_insert_with(|| std::fs::read_to_string(&path).ok());
    let Some(on_disk) = on_disk else {
        return FileGate::Refused(
            ofp,
            "model source file is missing or unreadable".to_string(),
        );
    };
    if !resolves_inside(root, &path) {
        return FileGate::Refused(ofp, OUTSIDE_REFUSAL.to_string());
    }
    let Some(expected) = resolved.dag.raw_code(uid) else {
        return FileGate::Skip;
    };
    if on_disk != expected {
        return FileGate::Refused(
            ofp,
            format!(
                "file on disk differs from {}",
                if resolved.is_source {
                    "the loaded project (was it edited mid-run?)"
                } else {
                    "the manifest's raw_code (a stale manifest is never patched)"
                }
            ),
        );
    }
    FileGate::Ok(ofp, path)
}

/// The finding identity the new-findings guard compares — `(rule, node,
/// related)`, the same key `--diff`'s pre-existing classification uses.
fn finding_key(f: &dbtl::Finding) -> (dbtl::LintRule, String, Vec<String>) {
    let (rule, node, related) = f.key();
    (rule, node.to_string(), related.to_vec())
}

/// The fixpoint loop: lint the current (patched) dag, group fixable
/// findings by node, plan + apply edits, rebuild, and re-lint until no
/// safe fix remains or `MAX_FIX_ROUNDS` trips. Each accepted file's
/// edits are committed to `overlay` only after the post-edit dag proves
/// the edit introduced no NEW finding on the node — a fix that creates
/// work is reverted, per the issue's guard. `write` (`--fix`) persists
/// the accepted set and drops any file that drifted mid-run from the
/// outcome, so the report dag describes what's really on disk.
pub(super) fn run_fixes(req: &FixRequest, write: bool) -> Result<FixOutcome, CliError> {
    let (root, manifest) = fix_plan(req.src)?;
    let primary = req.resolved.dag.primary_package();
    let mut overlay: BTreeMap<String, String> = BTreeMap::new();
    // uid → its file-gate verdict (asked once per uid, never re-asked).
    let mut checked: BTreeMap<String, FileGate> = BTreeMap::new();
    // abs path → disk bytes at first read — the drift check AND the
    // write-time TOCTOU baseline.
    let mut disk: BTreeMap<PathBuf, Option<String>> = BTreeMap::new();
    let mut warnings = BTreeSet::new();
    // The report's refusal list — `(file, rule, reason)` per edit the
    // run tried and didn't land, dedup'd like `warnings` so a recurring
    // unfixable file lists once, not once a round.
    let mut refused: BTreeSet<FixRefusal> = BTreeSet::new();
    // ofp → the rules whose edits were accepted into `overlay` for it —
    // the rule attribution a write-time skip needs (the file's edits
    // can't land, so each accepted rule's finding is a refusal).
    let mut applied_rules: BTreeMap<String, BTreeSet<dbtl::LintRule>> = BTreeMap::new();
    // Culprits already warned about — a permanently unfixable file
    // would otherwise re-warn every round the loop looks at it.
    let mut warned_culprits: BTreeSet<String> = BTreeSet::new();
    let mut fixable_pre = 0usize;

    let mut dag = patched_dag(&manifest, &overlay, req.resolved, req.src.scope);
    let mut hit_cap = true;
    for _round in 0..MAX_FIX_ROUNDS {
        // A fresh resolver every round — the lazy resolver's per-uid
        // memos would otherwise serve the pre-edit parse forever.
        let resolver = dbtl::SqlParseResolver::new(req.catalog.clone(), req.dialect);
        let outcome = evaluate_lint(
            &dag,
            req.cfg,
            req.base,
            req.baseline,
            req.fail_on,
            LintAux {
                sql: Some(&resolver),
                catalog: req.catalog.as_deref(),
                base_sql: req.base_sql,
            },
            req.selection,
        );
        if _round == 0 {
            fixable_pre = outcome.findings.iter().filter(|f| f.rule.fixable()).count();
        }
        // uid → the fixable rules flagged there this round.
        let mut by_node: BTreeMap<String, BTreeSet<dbtl::LintRule>> = BTreeMap::new();
        for f in &outcome.findings {
            if f.rule.fixable() {
                by_node
                    .entry(f.node_uid.clone())
                    .or_default()
                    .insert(f.rule);
            }
        }
        if by_node.is_empty() {
            hit_cap = false;
            break;
        }
        // Plan + tentatively apply, per node.
        struct Cand {
            uid: String,
            /// The rules whose findings the edits target — a post-edit
            /// finding under one of these is an incomplete fix, never an
            /// introduced one.
            rules: BTreeSet<dbtl::LintRule>,
            text: String,
        }
        let mut cands = Vec::new();
        for (uid, rules) in &by_node {
            let Some(raw) = dag.raw_code(uid) else {
                continue;
            };
            let gated = checked.entry(uid.clone()).or_insert_with(|| {
                node_file(
                    &dag,
                    req.resolved,
                    &root,
                    primary.as_deref(),
                    uid,
                    &mut disk,
                )
            });
            let ofp = match gated {
                FileGate::Ok(ofp, _) => ofp.clone(),
                // The file can't carry edits — warn and list every rule
                // whose finding this uid held; the refusal reason is the
                // warning's own tail so the lists can't disagree.
                FileGate::Refused(ofp, reason) => {
                    warnings.insert(format!("--fix: {ofp}: {reason} — skipped"));
                    for rule in rules {
                        refused.insert(FixRefusal {
                            file: ofp.clone(),
                            rule: *rule,
                            reason: reason.clone(),
                        });
                    }
                    continue;
                }
                FileGate::Skip => continue,
            };
            let plan = dbtl::plan_node_edits(&dag, &resolver, uid, rules);
            // A finding the planner refused lists its own reason —
            // the `;` inside Jinja, the CTE no scan could pin — even
            // while a sibling rule's edit still lands.
            for (rule, reason) in &plan.refused {
                refused.insert(FixRefusal {
                    file: ofp.clone(),
                    rule: *rule,
                    reason: reason.clone(),
                });
            }
            if plan.edits.is_empty() {
                warnings.insert(format!(
                    "--fix: {uid}: no safe edit for the finding(s) — left unchanged"
                ));
                continue;
            }
            let text = match dbtl::apply_fixes(
                raw,
                &plan.edits,
                req.dialect,
                Some((&dag, uid, &resolver)),
            ) {
                Ok(text) => text,
                Err(kind) => {
                    warnings.insert(format!(
                        "--fix: {uid}: planned edits overlap or fail the re-parse — left unchanged"
                    ));
                    // Every rule whose edit was in the set loses it —
                    // the refusal names the apply step's own reason.
                    for rule in plan.edits.iter().map(|e| e.rule).collect::<BTreeSet<_>>() {
                        refused.insert(FixRefusal {
                            file: ofp.clone(),
                            rule,
                            reason: kind.reason().to_string(),
                        });
                    }
                    continue;
                }
            };
            if text != raw {
                cands.push(Cand {
                    uid: uid.clone(),
                    rules: rules.clone(),
                    text,
                });
            }
        }
        if cands.is_empty() {
            hit_cap = false;
            break;
        }
        // Tentative overlay → rebuild → re-evaluate: the accepted set
        // is what the next round's dag must describe exactly.
        let mut candidate = overlay.clone();
        for c in &cands {
            candidate.insert(c.uid.clone(), c.text.clone());
        }
        let (post_manifest, dropped) = patched_manifest(&manifest, &candidate, req.resolved);
        let (post_dag, _) = dbtl::dag_from_manifest(&post_manifest);
        let post_dag = req.src.scope.apply_with_warnings(post_dag).0;
        let post_resolver = dbtl::SqlParseResolver::new(req.catalog.clone(), req.dialect);
        let post = evaluate_lint(
            &post_dag,
            req.guard_cfg,
            req.base,
            req.baseline,
            req.fail_on,
            LintAux {
                sql: Some(&post_resolver),
                catalog: req.catalog.as_deref(),
                base_sql: req.base_sql,
            },
            None,
        );
        // The "no new findings" guard: a fix may only REMOVE
        // findings under the rules it ran — anything new under any
        // other rule means the round's edits broke something. New
        // findings under the fixed rules are legal (the `a`-deleted-
        // makes-`b`-unread cascade the fixpoint exists for).
        let round_rules: BTreeSet<dbtl::LintRule> =
            cands.iter().flat_map(|c| c.rules.iter().copied()).collect();
        // The guard's pre-edit key set is evaluated under the FULL lint
        // set — no `--rules` overlay, no `--select` — or an introduced
        // finding a narrowed run can't see would slip through. It runs
        // only once a round has real candidates.
        let guard_pre = evaluate_lint(
            &dag,
            req.guard_cfg,
            req.base,
            req.baseline,
            req.fail_on,
            LintAux {
                sql: Some(&resolver),
                catalog: req.catalog.as_deref(),
                base_sql: req.base_sql,
            },
            None,
        );
        let pre_keys: BTreeSet<_> = guard_pre.findings.iter().map(finding_key).collect();
        let introduced: Vec<&dbtl::Finding> = post
            .findings
            .iter()
            .filter(|f| !pre_keys.contains(&finding_key(f)) && !round_rules.contains(&f.rule))
            .collect();
        // Attribute each introduced finding to the file that caused it:
        // the finding's own uid when that's an edited node (post-edit
        // text judges differently — a shadowed name unmasked, say), else
        // the edited node whose patched text dropped that parent (the
        // deleted CTE was its last reader — `unused_models` fires a
        // node over, on the ORPHANED side of the lost edge).
        let mut culprits: BTreeSet<String> = BTreeSet::new();
        let mut unattributed = false;
        for f in &introduced {
            let mut named = false;
            for c in &cands {
                let owns = c.uid == f.node_uid
                    || dropped
                        .get(&c.uid)
                        .is_some_and(|ps| ps.contains(&f.node_uid));
                if owns {
                    culprits.insert(c.uid.clone());
                    named = true;
                }
            }
            unattributed |= !named;
        }
        let rule_names = |introduced: &[&dbtl::Finding]| {
            introduced
                .iter()
                .map(|f| f.rule.name())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect::<Vec<_>>()
                .join("/")
        };
        // The ofp a uid's edits were gated to — every accepted uid
        // passed `node_file`, so this never misses; it exists because
        // the refusal list is keyed by file, not uid.
        let ofp_of = |uid: &str| -> Option<&String> {
            match checked.get(uid) {
                Some(FileGate::Ok(ofp, _)) => Some(ofp),
                _ => None,
            }
        };
        let mut changed = false;
        for c in cands {
            if unattributed || culprits.contains(&c.uid) {
                // The `;` kill is a single `;` byte — it drops no
                // parent and unmasks no token, so every attributable
                // culprit did it with a CTE delete. Keep the file's
                // other-rule edits (`;` fixes stay provably side-
                // effect-free); only the `unused_cte` delete reverts.
                let reduced: BTreeSet<dbtl::LintRule> = c
                    .rules
                    .iter()
                    .copied()
                    .filter(|r| *r != dbtl::LintRule::UnusedCte)
                    .collect();
                let mut kept_other = false;
                if !reduced.is_empty() {
                    if let Some(raw) = dag.raw_code(&c.uid) {
                        let edits = dbtl::plan_node_edits(&dag, &resolver, &c.uid, &reduced).edits;
                        if !edits.is_empty() {
                            if let Ok(text) = dbtl::apply_fixes(
                                raw,
                                &edits,
                                req.dialect,
                                Some((&dag, &c.uid, &resolver)),
                            ) {
                                if text != raw {
                                    kept_other = true;
                                    overlay.insert(c.uid.clone(), text);
                                    if let Some(ofp) = ofp_of(&c.uid) {
                                        applied_rules
                                            .entry(ofp.clone())
                                            .or_default()
                                            .extend(reduced.iter().copied());
                                    }
                                }
                            }
                        }
                    }
                }
                // Warn only when an edit was actually reverted — a
                // `;`-only file kept its fix (provably side-effect-free)
                // and has nothing to say.
                if reduced.len() < c.rules.len()
                    && warned_culprits.insert(format!("{}:{}", c.uid, rule_names(&introduced)))
                {
                    warnings.insert(format!(
                        "--fix: {}: the unused_cte edit would introduce a new {} finding — reverted{}",
                        c.uid,
                        rule_names(&introduced),
                        if kept_other { " (other fixes kept)" } else { "" }
                    ));
                    if let Some(ofp) = ofp_of(&c.uid) {
                        refused.insert(FixRefusal {
                            file: ofp.clone(),
                            rule: dbtl::LintRule::UnusedCte,
                            reason: format!(
                                "the edit would introduce a new {} finding",
                                rule_names(&introduced)
                            ),
                        });
                    }
                }
                changed |= kept_other;
                continue;
            }
            if let Some(ofp) = ofp_of(&c.uid) {
                applied_rules
                    .entry(ofp.clone())
                    .or_default()
                    .extend(c.rules.iter().copied());
            }
            overlay.insert(c.uid, c.text);
            changed = true;
        }
        if !changed {
            hit_cap = false;
            break;
        }
        dag = patched_dag(&manifest, &overlay, req.resolved, req.src.scope);
    }
    // The final evaluation counts what's left — `fixed` is the findings
    // that disappeared, not the edits attempted.
    let mut files = Vec::new();
    let mut fixed_findings = 0usize;
    if !overlay.is_empty() {
        for uid in overlay.keys() {
            // Every accepted uid passed `node_file` — a `(ofp, path)`
            // pair and its disk bytes both exist by construction.
            let Some((ofp, path)) = checked.get(uid).and_then(FileGate::ok) else {
                continue;
            };
            let Some(before) = disk.get(path).cloned().flatten() else {
                continue;
            };
            files.push(FixFile {
                ofp: ofp.clone(),
                path: path.clone(),
                before,
                after: overlay[uid].clone(),
            });
        }
        files.sort_by(|a, b| a.ofp.cmp(&b.ofp));
        if write {
            let (written, skipped) = write_fixed(&files)?;
            for (ofp, reason) in skipped {
                warnings.insert(format!("--fix: {ofp}: {reason} — left unchanged"));
                // Every rule whose edit was destined for the skipped
                // file keeps its finding — list each as refused.
                if let Some(rules) = applied_rules.get(&ofp) {
                    for rule in rules {
                        refused.insert(FixRefusal {
                            file: ofp.clone(),
                            rule: *rule,
                            reason: reason.clone(),
                        });
                    }
                }
            }
            if written.len() < files.len() {
                // A file that drifted mid-run kept its old bytes — its
                // edits leave the overlay so the report dag (and the
                // fixed count) describe what's really on disk.
                let keep: BTreeSet<&PathBuf> = written.iter().collect();
                files.retain(|f| keep.contains(&f.path));
                overlay.retain(|uid, _| {
                    checked
                        .get(uid)
                        .and_then(FileGate::ok)
                        .is_some_and(|(_, p)| keep.contains(p))
                });
                dag = patched_dag(&manifest, &overlay, req.resolved, req.src.scope);
            }
        }
        let resolver = dbtl::SqlParseResolver::new(req.catalog.clone(), req.dialect);
        let fin = evaluate_lint(
            &dag,
            req.cfg,
            req.base,
            req.baseline,
            req.fail_on,
            LintAux {
                sql: Some(&resolver),
                catalog: req.catalog.as_deref(),
                base_sql: req.base_sql,
            },
            req.selection,
        );
        let fixable_post = fin.findings.iter().filter(|f| f.rule.fixable()).count();
        fixed_findings = fixable_pre.saturating_sub(fixable_post);
        // A round hitting the cap that still fixed everything IS a
        // convergence — only warn when fixable findings remain.
        if hit_cap && fixable_post > 0 {
            warnings.insert(format!(
                "--fix: stopped after {MAX_FIX_ROUNDS} rounds without converging — \
                 findings that remain are reported"
            ));
        }
    }
    Ok(FixOutcome {
        dag,
        warnings: warnings.into_iter().collect(),
        files,
        fixed_findings,
        refused: refused.into_iter().collect(),
    })
}

/// The refusal reason for a model file that is a symlink — the gate and
/// the write both report it.
const SYMLINK_REFUSAL: &str = "file is a symbolic link (--fix does not write through links)";

/// Whether `path` itself is a symlink (not followed).
fn is_symlink(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

/// The refusal reason for a model file whose directory resolves outside
/// the project root.
const OUTSIDE_REFUSAL: &str =
    "file resolves outside the project (a parent directory is a symbolic link)";

/// Whether `path`'s directory, with every link resolved, still lies
/// under `root` (resolved too). The lexical `..` check can't see a
/// linked directory partway down — `models/shared -> /elsewhere` would
/// send the temp file and the rename outside the project. Linked
/// directories that stay inside the project keep working. On Windows,
/// `canonicalize` resolves junctions the same way. A path that can't be
/// resolved counts as outside.
fn resolves_inside(root: &Path, path: &Path) -> bool {
    let Some(dir) = path.parent() else {
        return false;
    };
    match (root.canonicalize(), dir.canonicalize()) {
        (Ok(root), Ok(dir)) => dir.starts_with(root),
        _ => false,
    }
}

/// `(ofp, refusal reason)` per file [`write_fixed`] left alone — the
/// caller formats the warning and the refusal row from the pair.
type WriteSkip = (String, String);

/// `--fix`'s write: a sibling temp file + `rename`, so a crash mid-write
/// can never leave a half-written `.sql`. The target is checked against
/// the `before` bytes twice: once up front (a file that already drifted
/// costs no temp file), and again after the temp file is written and
/// synced, right before the rename — an edit saved, or a link swapped
/// in, while the temp file was being prepared is skipped with a
/// warning, never stomped. Returns the written paths plus `(ofp,
/// reason)` for each skipped file — the caller formats the warning and
/// the refusal row from the pair.
///
/// Two POSIX races remain. POSIX has no rename that fails when the
/// target changed, so an edit landing between the last check and the
/// rename (an `lstat`, an open and a read of the file) is replaced. And
/// the rename names the temp file by path after its handle is closed: an
/// account that can write to the model's directory could swap the
/// temp entry in that gap — but that account can already rewrite the
/// model file itself, so `--fix` doesn't try to defend against it.
fn write_fixed(files: &[FixFile]) -> Result<(Vec<PathBuf>, Vec<WriteSkip>), CliError> {
    write_fixed_with(files, |_| {})
}

/// [`write_fixed`] with a hook that runs after each temp file is synced
/// and before the target's last check — the tests change the target
/// there to land in the window the last check covers.
fn write_fixed_with(
    files: &[FixFile],
    mut before_last_check: impl FnMut(&FixFile),
) -> Result<(Vec<PathBuf>, Vec<WriteSkip>), CliError> {
    let mut written = Vec::new();
    let mut skipped = Vec::new();
    for f in files {
        if let Some(reason) = target_drift(&f.path, &f.before) {
            skipped.push((f.ofp.clone(), reason));
            continue;
        }
        let (tmp, mut file) = create_sibling_temp(&f.path)
            .with_context(|| format!("failed to create a temp file beside {}", f.path.display()))
            .input()?;
        // The rename would otherwise drop the file's mode (execute bit,
        // restrictive umask) — carry the original permissions over before
        // any bytes land. A file we can't re-permission stays untouched
        // rather than land with a wider default mode.
        if let Ok(meta) = std::fs::metadata(&f.path) {
            if file.set_permissions(meta.permissions()).is_err() {
                drop(file);
                let _ = std::fs::remove_file(&tmp);
                skipped.push((
                    f.ofp.clone(),
                    "could not carry the file's permissions to the replacement".to_string(),
                ));
                continue;
            }
        }
        if let Err(e) = file
            .write_all(f.after.as_bytes())
            .and_then(|()| file.sync_all())
        {
            drop(file);
            let _ = std::fs::remove_file(&tmp);
            return Err(e)
                .with_context(|| format!("failed to write {}", tmp.display()))
                .input();
        }
        drop(file);
        before_last_check(f);
        if let Some(reason) = target_drift(&f.path, &f.before) {
            let _ = std::fs::remove_file(&tmp);
            skipped.push((f.ofp.clone(), reason));
            continue;
        }
        if let Err(e) = std::fs::rename(&tmp, &f.path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e)
                .with_context(|| format!("failed to replace {}", f.path.display()))
                .input();
        }
        written.push(f.path.clone());
    }
    Ok((written, skipped))
}

/// Why `path` no longer holds what the run read — `None` while it is
/// still a regular file (not a link) whose bytes are `before`. Nothing
/// here follows a link at `path`: `lstat` decides the type, and on Unix
/// the opened handle must be the same file (device + inode) `lstat`
/// saw, so a swap between the two counts as a change.
fn target_drift(path: &Path, before: &str) -> Option<String> {
    let changed = || Some("file changed on disk during the run".to_string());
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return changed();
    };
    if meta.file_type().is_symlink() {
        return Some(SYMLINK_REFUSAL.to_string());
    }
    if !meta.is_file() {
        return changed();
    }
    let Ok(mut file) = std::fs::File::open(path) else {
        return changed();
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let same = file
            .metadata()
            .is_ok_and(|m| m.dev() == meta.dev() && m.ino() == meta.ino());
        if !same {
            return changed();
        }
    }
    let mut current = String::new();
    if file.read_to_string(&mut current).is_err() || current != before {
        return changed();
    }
    None
}

/// A new, empty temp file in `target`'s directory (so the `rename` stays
/// on one filesystem). The name carries a per-process random suffix and
/// the open is `create_new` — an existing file or a planted symlink at
/// the name fails the open instead of being truncated or followed, and
/// the next name is tried. Owner-only on Unix until the caller copies the
/// target's mode over.
fn create_sibling_temp(target: &Path) -> std::io::Result<(PathBuf, std::fs::File)> {
    use std::hash::{BuildHasher, Hasher};
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    // `RandomState` is seeded from the OS's randomness — unpredictable to
    // another user, without a new dependency in the shipped binary.
    let seed = std::collections::hash_map::RandomState::new();
    for attempt in 0..100u32 {
        let mut h = seed.build_hasher();
        h.write_u32(std::process::id());
        h.write_u32(attempt);
        let tmp = target.with_file_name(format!(".{name}.{:016x}.dbtl-tmp", h.finish()));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        match opts.open(&tmp) {
            Ok(file) => return Ok((tmp, file)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "could not create a unique temp file",
    ))
}

/// The `--fix-dry-run` preview for one file — a unified-diff-shaped
/// listing: `---`/`+++` carry the project-relative path, hunks hold 3
/// lines of context, and a last line lacking its newline gets the
/// conventional `\ No newline at end of file` marker. Line-based LCS —
/// enough for "what would change", not a `patch(1)` byte-perfect copy.
pub(super) fn unified_diff(ofp: &str, before: &str, after: &str) -> String {
    let a: Vec<&str> = before.split_inclusive('\n').collect();
    let b: Vec<&str> = after.split_inclusive('\n').collect();
    let (n, m) = (a.len(), b.len());
    // The LCS table is O(n·m) — a generated SQL file over ~10k lines a
    // side would allocate hundreds of MB for a preview. Past the cap a
    // coarse whole-file hunk shows the same before/after.
    const MAX_LCS_CELLS: usize = 4_000_000;
    if n.saturating_mul(m) > MAX_LCS_CELLS {
        let mut out = format!("--- a/{ofp}\n+++ b/{ofp}\n@@ -1,{n} +1,{m} @@\n");
        for line in &a {
            emit_diff_line(&mut out, '-', line);
        }
        for line in &b {
            emit_diff_line(&mut out, '+', line);
        }
        return out;
    }
    let mut dp = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if a[i] == b[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    // Op walk: `K` keep, `D` delete from `a`, `I` insert from `b` — each
    // carries its own index so hunks can compute the `@@` ranges.
    #[derive(Clone, Copy)]
    enum Op {
        K(usize, usize),
        D(usize),
        I(usize),
    }
    let mut ops = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < n && j < m {
        if a[i] == b[j] {
            ops.push(Op::K(i, j));
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            ops.push(Op::D(i));
            i += 1;
        } else {
            ops.push(Op::I(j));
            j += 1;
        }
    }
    while i < n {
        ops.push(Op::D(i));
        i += 1;
    }
    while j < m {
        ops.push(Op::I(j));
        j += 1;
    }
    let a_line = |o: &Op| matches!(o, Op::K(..) | Op::D(_));
    let b_line = |o: &Op| matches!(o, Op::K(..) | Op::I(_));
    // Group into hunks: changed ops plus CTX keep-lines either side,
    // two changes merging when their context windows would touch.
    const CTX: usize = 3;
    let mut out = format!("--- a/{ofp}\n+++ b/{ofp}\n");
    let mut idx = 0usize;
    while idx < ops.len() {
        let mut s = idx;
        while s < ops.len() && matches!(ops[s], Op::K(..)) {
            s += 1;
        }
        if s == ops.len() {
            break;
        }
        let mut e = s;
        loop {
            let mut g = e + 1;
            while g < ops.len() && matches!(ops[g], Op::K(..)) && g - e <= 2 * CTX {
                g += 1;
            }
            if g < ops.len() && !matches!(ops[g], Op::K(..)) {
                e = g;
            } else {
                break;
            }
        }
        let hunk_start = s.saturating_sub(CTX);
        let mut hunk_end = e + 1;
        let mut kept = 0;
        while hunk_end < ops.len() && matches!(ops[hunk_end], Op::K(..)) && kept < CTX {
            hunk_end += 1;
            kept += 1;
        }
        let hunk = &ops[hunk_start..hunk_end];
        let o_count = hunk.iter().filter(|o| a_line(o)).count();
        let n_count = hunk.iter().filter(|o| b_line(o)).count();
        // `@@` starts: the first a/b-carrying op's 1-based index — or,
        // for a pure-insert/delete hunk, the count of that side's lines
        // consumed before the hunk (the `-0,0` insertion convention).
        let o_start = hunk
            .iter()
            .find_map(|o| match o {
                Op::K(ai, _) | Op::D(ai) => Some(ai + 1),
                _ => None,
            })
            .unwrap_or_else(|| ops[..hunk_start].iter().filter(|o| a_line(o)).count());
        let n_start = hunk
            .iter()
            .find_map(|o| match o {
                Op::K(_, bi) | Op::I(bi) => Some(bi + 1),
                _ => None,
            })
            .unwrap_or_else(|| ops[..hunk_start].iter().filter(|o| b_line(o)).count());
        out += &format!("@@ -{o_start},{o_count} +{n_start},{n_count} @@\n");
        for op in hunk {
            match *op {
                Op::K(ai, _) => emit_diff_line(&mut out, ' ', a[ai]),
                Op::D(ai) => emit_diff_line(&mut out, '-', a[ai]),
                Op::I(bi) => emit_diff_line(&mut out, '+', b[bi]),
            }
        }
        idx = hunk_end;
    }
    out
}

/// One diff body line — the prefix char, the line text, and the
/// end-of-file marker when the line carries no `\n`.
fn emit_diff_line(out: &mut String, prefix: char, line: &str) {
    out.push(prefix);
    out.push_str(line);
    if !line.ends_with('\n') {
        out.push('\n');
        out.push_str("\\ No newline at end of file\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A model file holding `select 1 as x;\n` and the `FixFile` that
    /// drops its `;` — the state `run_fixes` hands `write_fixed`.
    fn fix_file(dir: &Path) -> FixFile {
        let path = dir.join("m.sql");
        std::fs::write(&path, "select 1 as x;\n").unwrap();
        FixFile {
            ofp: "models/m.sql".to_string(),
            path,
            before: "select 1 as x;\n".to_string(),
            after: "select 1 as x\n".to_string(),
        }
    }

    /// The `.dbtl-tmp` files left in `dir`.
    fn temp_files(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .filter(|n| n.ends_with(".dbtl-tmp"))
            .collect()
    }

    #[test]
    fn write_fixed_replaces_an_unchanged_file() {
        let tmp = tempfile::tempdir().unwrap();
        let f = fix_file(tmp.path());
        let (written, skipped) = write_fixed(std::slice::from_ref(&f)).unwrap();
        assert_eq!(written, vec![f.path.clone()]);
        assert!(skipped.is_empty());
        assert_eq!(std::fs::read_to_string(&f.path).unwrap(), f.after);
        assert!(temp_files(tmp.path()).is_empty());
    }

    #[test]
    fn write_fixed_keeps_an_edit_saved_while_the_temp_file_was_prepared() {
        // The edit lands after the temp file is written and synced — the
        // last check before the rename must see it.
        let tmp = tempfile::tempdir().unwrap();
        let f = fix_file(tmp.path());
        let (written, skipped) = write_fixed_with(std::slice::from_ref(&f), |f| {
            std::fs::write(&f.path, "select 2 as y;\n").unwrap();
        })
        .unwrap();
        assert!(written.is_empty());
        assert_eq!(
            skipped,
            vec![(
                f.ofp.clone(),
                "file changed on disk during the run".to_string()
            )]
        );
        assert_eq!(
            std::fs::read_to_string(&f.path).unwrap(),
            "select 2 as y;\n",
            "the user's edit survives"
        );
        assert!(
            temp_files(tmp.path()).is_empty(),
            "the temp file is removed"
        );
    }

    #[cfg(unix)]
    #[test]
    fn write_fixed_keeps_a_link_swapped_in_while_the_temp_file_was_prepared() {
        // A link with the same bytes behind it replaces the target after
        // the sync: the rename would turn it back into a regular file, so
        // the write is refused and the link stays.
        let tmp = tempfile::tempdir().unwrap();
        let f = fix_file(tmp.path());
        let elsewhere = tmp.path().join("elsewhere.sql");
        std::fs::write(&elsewhere, &f.before).unwrap();
        let (written, skipped) = write_fixed_with(std::slice::from_ref(&f), |f| {
            std::fs::remove_file(&f.path).unwrap();
            std::os::unix::fs::symlink(&elsewhere, &f.path).unwrap();
        })
        .unwrap();
        assert!(written.is_empty());
        assert_eq!(skipped, vec![(f.ofp.clone(), SYMLINK_REFUSAL.to_string())]);
        assert!(std::fs::symlink_metadata(&f.path)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), f.before);
        assert!(temp_files(tmp.path()).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn resolves_inside_follows_links_to_where_they_land() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("project");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(root.join("models/real")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("models/out")).unwrap();
        std::os::unix::fs::symlink(root.join("models/real"), root.join("models/in")).unwrap();
        assert!(resolves_inside(&root, &root.join("models/real/m.sql")));
        assert!(resolves_inside(&root, &root.join("models/in/m.sql")));
        assert!(!resolves_inside(&root, &root.join("models/out/m.sql")));
        assert!(
            !resolves_inside(&root, &root.join("models/missing/m.sql")),
            "an unresolvable directory counts as outside"
        );
    }
}
