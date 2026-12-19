//! CLI-level coverage for the `dbtl lint` subcommand and the severity-aware
//! lint gate `check --lint` shares: the exit-code classes (0 pass / 1 gate /
//! 2 usage / 3 input), `--fail-on` precedence, the baseline file lifecycle,
//! `--diff`'s new-violation narrowing, and the `--list-rules`/`--explain`
//! query modes — all through the real binary, no TTY involved.

mod common;

use common::{
    dbtl, manifest_in, manifest_path as fixture_manifest, run, sample_manifest_path, stderr,
    stdout, SAMPLE_PROJECT,
};
use std::path::{Path, PathBuf};

/// `run` with the working dir pinned — query-mode tests need an empty
/// directory so auto-detect can't find a data source.
fn run_in(dir: &Path, args: &[&str]) -> std::process::Output {
    dbtl(args).current_dir(dir).output().expect("run dbtl")
}

fn lint_on(manifest: &Path, extra: &[&str]) -> std::process::Output {
    let mut args: Vec<&str> = vec!["lint", "--manifest"];
    let m = manifest.to_str().unwrap();
    args.push(m);
    args.extend_from_slice(extra);
    run(&args)
}

// ---- the gate exit code: findings + fail_on -------------------------------

#[test]
fn error_findings_exit_one_and_warn_only_exits_zero() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manifest_in(tmp.path());
    let out = lint_on(&m, &[]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "error findings fail by default, stderr: {}",
        stderr(&out)
    );
    let stdout = stdout(&out);
    assert!(stdout.contains("error["), "verdict line: {stdout}");

    // Downgrade every firing rule to warn → only warnings remain → pass.
    std::fs::write(
        tmp.path().join(".dbtl.yml"),
        "lint:\n  rules:\n    direct_join_to_source: {severity: warn}\n    multiple_sources_joined: {severity: warn}\n    source_fanout: {severity: warn}\n    model_fanout: {severity: warn}\n    rejoining_upstream: {severity: warn}\n    missing_primary_key_tests: {severity: warn}\n",
    )
    .unwrap();
    let out = lint_on(&m, &[]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "warn-only findings report but pass, stderr: {}",
        stderr(&out)
    );
    let text = common::stdout(&out);
    assert!(text.contains("warning["), "verdict line: {text}");
    // …but `--fail-on warn` fails on them again.
    let out = lint_on(&m, &["--fail-on", "warn"]);
    assert_eq!(out.status.code(), Some(1), "stderr: {}", stderr(&out));
    // …and `--fail-on never` reports without failing even errors.
    std::fs::remove_file(tmp.path().join(".dbtl.yml")).unwrap();
    let out = lint_on(&m, &["--fail-on", "never"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "never is report-only, stderr: {}",
        stderr(&out)
    );
}

#[test]
fn cli_fail_on_beats_the_config_file() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manifest_in(tmp.path());
    // `fail_on: warn` in the file fails on the fixture's error findings.
    std::fs::write(tmp.path().join(".dbtl.yml"), "fail_on: warn\n").unwrap();
    let out = lint_on(&m, &[]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "the file's fail_on applies, stderr: {}",
        stderr(&out)
    );
    // `fail_on: never` in the file passes even with error findings…
    std::fs::write(tmp.path().join(".dbtl.yml"), "fail_on: never\n").unwrap();
    let out = lint_on(&m, &[]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    // …but the CLI flag wins over the file either way.
    let out = lint_on(&m, &["--fail-on", "error"]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "CLI --fail-on beats the file, stderr: {}",
        stderr(&out)
    );
}

#[test]
fn cli_fail_on_beats_file_fail_on_warn() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manifest_in(tmp.path());
    // Every firing rule at warn + `fail_on: warn` in the file: the warnings
    // themselves fail the run under the file's threshold.
    std::fs::write(
        tmp.path().join(".dbtl.yml"),
        "fail_on: warn\nlint:\n  rules:\n    direct_join_to_source: {severity: warn}\n    multiple_sources_joined: {severity: warn}\n    source_fanout: {severity: warn}\n    model_fanout: {severity: warn}\n    rejoining_upstream: {severity: warn}\n    missing_primary_key_tests: {severity: warn}\n",
    )
    .unwrap();
    let out = lint_on(&m, &[]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "the file's fail_on: warn gates warn findings, stderr: {}",
        stderr(&out)
    );
    // The CLI flag wins back the other direction too: error-only gating
    // ignores the warnings entirely.
    let out = lint_on(&m, &["--fail-on", "error"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "CLI --fail-on error beats the file's warn, stderr: {}",
        stderr(&out)
    );
}

#[test]
fn warn_findings_report_with_their_severity() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manifest_in(tmp.path());
    std::fs::write(
        tmp.path().join(".dbtl.yml"),
        "lint:\n  rules:\n    direct_join_to_source: {severity: warn}\n",
    )
    .unwrap();
    let out = lint_on(&m, &[]);
    assert_eq!(out.status.code(), Some(1), "stderr: {}", stderr(&out));
    let stdout = stdout(&out);
    // The finding header carries the configured severity tag…
    assert!(
        stdout.contains("warning[direct_join_to_source]:"),
        "warn-severity finding headers: {stdout}"
    );
    // …and the block carries its position anchor + fix guidance.
    assert!(
        stdout.contains("--> ") && stdout.contains("= help:"),
        "an annotated block per finding: {stdout}"
    );
}

// ---- usage errors: exit 2 --------------------------------------------------

#[test]
fn usage_errors_exit_two() {
    let m = fixture_manifest();
    let m_str = m.to_str().unwrap();
    for args in [
        // An unknown rule name.
        vec!["lint", "--manifest", m_str, "--rules", "not_a_rule"],
        // An unknown --explain id.
        vec!["lint", "--explain", "not_a_rule"],
        // --list-rules / --explain are mutually exclusive.
        vec!["lint", "--list-rules", "--explain", "root_models"],
        // --write-baseline is a snapshot — it can't combine with query
        // modes or with --diff.
        vec!["lint", "--list-rules", "--write-baseline"],
        vec![
            "lint",
            "--manifest",
            m_str,
            "--write-baseline",
            "b.json",
            "--diff",
            m_str,
        ],
        // Flags that only shape a loaded graph have no effect under the
        // query modes — they are rejected, not silently dropped, on either
        // side of the subcommand.
        vec!["lint", "--list-rules", "--diff", m_str],
        vec!["--diff", m_str, "lint", "--list-rules"],
        vec!["lint", "--explain", "root_models", "--diff", m_str],
        vec!["lint", "--list-rules", "--include-packages"],
        // Global flags lint doesn't consume. (`--catalog`/`--sql-dialect`
        // ARE consumed: they feed the SQL/catalog-backed rules.)
        vec!["lint", "--manifest", m_str, "--run-results", "r.json"],
    ] {
        let out = run(&args);
        assert_eq!(
            out.status.code(),
            Some(2),
            "{args:?} is a usage error, stderr: {}",
            stderr(&out)
        );
    }
}

#[test]
fn unknown_rule_and_explain_errors_list_the_valid_ids() {
    let m = fixture_manifest();
    for args in [
        vec!["lint", "--manifest", m.to_str().unwrap(), "--rules", "nope"],
        vec!["lint", "--explain", "nope"],
    ] {
        let out = run(&args);
        assert_eq!(out.status.code(), Some(2), "stderr: {}", stderr(&out));
        let err = stderr(&out);
        assert!(
            err.contains("root_models") && err.contains("nope"),
            "the error names the bad id and the valid set: {err}"
        );
    }
}

#[test]
fn removed_rule_ids_error_with_the_replacement_guidance() {
    let m = fixture_manifest();
    // A REMOVED rule id is still a usage error everywhere rules are named —
    // but the message names the replacement coverage, not the valid set.
    for args in [
        vec![
            "lint",
            "--manifest",
            m.to_str().unwrap(),
            "--rules",
            "undocumented_public_models",
        ],
        vec!["lint", "--explain", "undocumented_public_models"],
        vec![
            "check",
            "--manifest",
            m.to_str().unwrap(),
            "--rules",
            "undocumented_public_models",
        ],
    ] {
        let out = run(&args);
        assert_eq!(
            out.status.code(),
            Some(2),
            "{args:?} is a usage error, stderr: {}",
            stderr(&out)
        );
        let err = stderr(&out);
        assert!(
            err.contains("undocumented_public_models")
                && err.contains("removed")
                && err.contains("undocumented_models")
                && err.contains("undocumented_columns"),
            "the guidance names the id and its replacements: {err}"
        );
        assert!(
            !err.contains("unknown lint rule"),
            "a removed id isn't reported as unknown: {err}"
        );
    }
}

#[test]
fn removed_rule_in_config_is_a_usage_error_with_guidance() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manifest_in(tmp.path());
    std::fs::write(
        tmp.path().join(".dbtl.yml"),
        "lint:\n  rules:\n    undocumented_public_models: false\n",
    )
    .unwrap();
    let out = lint_on(&m, &[]);
    assert_eq!(
        out.status.code(),
        Some(2),
        "the removed id in .dbtl.yml is usage, stderr: {}",
        stderr(&out)
    );
    let err = stderr(&out);
    assert!(
        err.contains("undocumented_public_models")
            && err.contains("removed")
            && err.contains("undocumented_models"),
        "the config error names the replacements: {err}"
    );
}

#[test]
fn unknown_rules_fail_before_the_data_load() {
    // `--rules` validation precedes source resolution — a bad name must be
    // a usage error (2), not masked by the missing manifest's input error.
    let out = run(&[
        "lint",
        "--manifest",
        "/nonexistent/dbtl_lint_input",
        "--rules",
        "not_a_rule",
    ]);
    assert_eq!(
        out.status.code(),
        Some(2),
        "usage error before data load, stderr: {}",
        stderr(&out)
    );
    let out = run(&[
        "check",
        "--manifest",
        "/nonexistent/dbtl_lint_input",
        "--rules",
        "not_a_rule",
    ]);
    assert_eq!(
        out.status.code(),
        Some(2),
        "check validates first too, stderr: {}",
        stderr(&out)
    );
}

#[test]
fn malformed_config_is_a_usage_error() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manifest_in(tmp.path());
    std::fs::write(
        tmp.path().join(".dbtl.yml"),
        "lint:\n  rules:\n    bogus_rule: false\n",
    )
    .unwrap();
    let out = lint_on(&m, &[]);
    assert_eq!(
        out.status.code(),
        Some(2),
        "malformed .dbtl.yml is usage, stderr: {}",
        stderr(&out)
    );
    assert!(
        stderr(&out).contains("bogus_rule"),
        "the parse reason reaches stderr: {}",
        stderr(&out)
    );
    // The query modes load the config too — same classification.
    let out = lint_on(&m, &["--list-rules"]);
    assert_eq!(out.status.code(), Some(2), "stderr: {}", stderr(&out));
}

// ---- input errors: exit 3 --------------------------------------------------

#[test]
fn input_errors_exit_three() {
    let out = run(&["lint", "--manifest", "/nonexistent/dbtl_lint_input"]);
    assert_eq!(
        out.status.code(),
        Some(3),
        "a missing manifest is an input error, stderr: {}",
        stderr(&out)
    );

    // A broken baseline file is input, not usage: a frozen set we can't
    // read must never silently un-freeze every violation.
    let tmp = tempfile::tempdir().unwrap();
    let m = manifest_in(tmp.path());
    std::fs::write(tmp.path().join(".dbtl-baseline.json"), "not json{{").unwrap();
    let out = lint_on(&m, &[]);
    assert_eq!(
        out.status.code(),
        Some(3),
        "a broken baseline is input, stderr: {}",
        stderr(&out)
    );
}

// ---- the baseline file lifecycle -------------------------------------------

#[test]
fn write_baseline_freezes_every_finding_then_passes() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manifest_in(tmp.path());
    let baseline = tmp.path().join("baseline.json");

    let out = lint_on(&m, &["--write-baseline", baseline.to_str().unwrap()]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "writes always exit 0, stderr: {}",
        stderr(&out)
    );
    assert!(
        stdout(&out).contains("wrote") && stdout(&out).contains("finding(s)"),
        "the write message: {}",
        stdout(&out)
    );

    // The written file makes every finding baselined → clean pass.
    std::fs::write(
        tmp.path().join(".dbtl.yml"),
        format!("lint:\n  baseline: {}\n", baseline.display()),
    )
    .unwrap();
    let out = lint_on(&m, &[]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "baselined findings don't fail, stderr: {}",
        stderr(&out)
    );
    let stdout = stdout(&out);
    assert!(stdout.contains("baselined"), "the count shows: {stdout}");

    // `--no-baseline` brings the findings back.
    let out = lint_on(&m, &["--no-baseline"]);
    assert_eq!(out.status.code(), Some(1), "stderr: {}", stderr(&out));
}

#[test]
fn write_baseline_is_byte_deterministic_and_defaults_beside_the_source() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manifest_in(tmp.path());

    // Bare `--write-baseline` lands at <manifest dir>/.dbtl-baseline.json.
    let out = lint_on(&m, &["--write-baseline"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let default_path = tmp.path().join(".dbtl-baseline.json");
    let first = std::fs::read(&default_path).expect("baseline written beside the manifest");
    // Same project, second write → byte-identical (deterministic output).
    let out = lint_on(&m, &["--write-baseline"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert_eq!(
        std::fs::read(&default_path).unwrap(),
        first,
        "two writes over the same input are byte-identical"
    );
    // …and the default-path file is picked up on the next run with no flag.
    let out = lint_on(&m, &[]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "the default baseline path is read back, stderr: {}",
        stderr(&out)
    );
}

#[test]
fn missing_explicit_baseline_warns_but_still_runs() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manifest_in(tmp.path());
    std::fs::write(
        tmp.path().join(".dbtl.yml"),
        "lint:\n  baseline: nope.json\n",
    )
    .unwrap();
    let out = lint_on(&m, &[]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "lint still evaluates without the file, stderr: {}",
        stderr(&out)
    );
    assert!(
        stderr(&out).contains("warning"),
        "the missing explicit baseline warns: {}",
        stderr(&out)
    );
}

#[test]
fn baseline_entries_for_a_removed_rule_are_ignored_with_one_warning() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manifest_in(tmp.path());
    // Freeze every current finding, then append two rows for a REMOVED
    // rule — they must never match, never error the file, and surface as
    // exactly one stderr warning carrying the ignored count.
    let out = lint_on(&m, &["--write-baseline"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let baseline = tmp.path().join(".dbtl-baseline.json");
    let mut file: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&baseline).unwrap()).unwrap();
    let rows = file["findings"].as_array_mut().unwrap();
    for uid in ["model.p.a", "model.p.b"] {
        rows.push(serde_json::json!({
            "rule": "undocumented_public_models",
            "node": uid,
            "related": [],
        }));
    }
    std::fs::write(&baseline, serde_json::to_vec(&file).unwrap()).unwrap();
    let out = lint_on(&m, &[]);
    let err = stderr(&out);
    assert_eq!(
        err.matches("ignoring 2 entries for removed rule undocumented_public_models")
            .count(),
        1,
        "one warning with the ignored count: {err}"
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "the live entries still freeze everything: {err}"
    );
}

#[test]
fn write_baseline_under_rules_merges_instead_of_overwriting() {
    // `--write-baseline --rules X` freezes X's findings but must carry the
    // rows for every rule the subset never evaluated — a plain overwrite
    // would silently un-freeze violations nobody re-checked.
    let tmp = tempfile::tempdir().unwrap();
    let m = manifest_in(tmp.path());
    let baseline = tmp.path().join(".dbtl-baseline.json");

    let out = lint_on(&m, &["--write-baseline"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let full: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&baseline).unwrap()).unwrap();
    let all_rows = full["findings"].as_array().unwrap();
    let all_rules: std::collections::BTreeSet<&str> = all_rows
        .iter()
        .map(|f| f["rule"].as_str().unwrap())
        .collect();
    assert!(
        all_rules.contains("rejoining_upstream") && all_rules.len() > 1,
        "the fixture produces a multi-rule baseline incl. rejoining: {all_rules:?}"
    );

    // A row for `root_models` — a rule that produces NO findings on this
    // fixture — mimics a baseline the project curated by hand; it must
    // survive the subset rewrite untouched.
    let mut edited = full.clone();
    edited["findings"].as_array_mut().unwrap().push(
        serde_json::json!({"rule": "root_models", "node": "model.jaffle_finance.hand_kept", "related": []}),
    );
    std::fs::write(&baseline, serde_json::to_vec(&edited).unwrap()).unwrap();

    let out = lint_on(&m, &["--rules", "rejoining_upstream", "--write-baseline"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let out_text = stdout(&out);
    assert!(
        out_text.contains("kept for rules that did not run"),
        "the write reports the carried rows: {out_text}"
    );

    let merged: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&baseline).unwrap()).unwrap();
    let rows = merged["findings"].as_array().unwrap();
    // Every non-rejoining row from the first write + the hand row survive
    // untouched — only rejoining_upstream's rows were rewritten.
    let merged_rules: std::collections::BTreeSet<&str> =
        rows.iter().map(|f| f["rule"].as_str().unwrap()).collect();
    for rule in &all_rules {
        assert!(
            merged_rules.contains(rule),
            "{rule}'s frozen rows survive the subset rewrite"
        );
    }
    assert!(
        rows.iter()
            .any(|f| f["node"] == "model.jaffle_finance.hand_kept"),
        "the curated row carried over"
    );
    // And the rewrite emits rejoining_upstream under its node-scoped key —
    // `related` is context, not identity.
    for f in rows.iter().filter(|f| f["rule"] == "rejoining_upstream") {
        assert_eq!(
            f["related"],
            serde_json::json!([]),
            "rejoining_upstream writes the node key: {f}"
        );
    }
}

// ---- --diff: only new violations count --------------------------------------

#[test]
fn check_and_lint_count_the_same_findings() {
    let m = fixture_manifest();
    // `lint --format json`: with no baseline file beside the fixture, the
    // counted set is exactly the non-baselined findings across every gate.
    let out = lint_on(&m, &["--format", "json"]);
    assert_eq!(out.status.code(), Some(1));
    let lint_json: serde_json::Value =
        serde_json::from_str(&stdout(&out)).expect("lint stdout is pure JSON");
    let mut lint_counted: Vec<(String, String)> = lint_json["gates"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|g| {
            g["findings"]
                .as_array()
                .map(|a| a.iter())
                .unwrap_or_default()
        })
        .filter(|f| f["baselined"] == false)
        .map(|f| {
            (
                f["rule"].as_str().unwrap().to_string(),
                f["node_uid"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    lint_counted.sort();

    // `check --lint --format json`: each lint gate carries exactly the
    // findings that gated — by construction the same counted set.
    let out = run(&[
        "check",
        "--manifest",
        m.to_str().unwrap(),
        "--lint",
        "--format",
        "json",
    ]);
    assert_eq!(out.status.code(), Some(1));
    let check_json: serde_json::Value =
        serde_json::from_str(&stdout(&out)).expect("check stdout is pure JSON");
    let mut check_counted: Vec<(String, String)> = check_json["gates"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|g| g["id"].as_str().is_some_and(|n| n.starts_with("lint:")))
        .flat_map(|g| {
            g["findings"]
                .as_array()
                .map(|a| a.iter())
                .unwrap_or_default()
        })
        .filter(|f| f["baselined"] == false)
        .map(|f| {
            (
                f["rule"].as_str().unwrap().to_string(),
                f["node_uid"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    check_counted.sort();

    assert_eq!(
        lint_counted, check_counted,
        "lint and check count the same findings from the same input"
    );
}

#[test]
fn baseline_file_and_diff_compose_at_the_cli() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manifest_in(tmp.path());
    // Freeze every current finding at the default path, then self-diff:
    // the frozen findings classify as baselined — the baseline file wins
    // the partition over the diff's pre-existing bucket.
    let out = lint_on(&m, &["--write-baseline"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let out = lint_on(&m, &["--diff", m.to_str().unwrap()]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "baselined findings don't count, stderr: {}",
        stderr(&out)
    );
    let stdout = stdout(&out);
    assert!(
        stdout.contains("No findings") && stdout.contains("baselined"),
        "the baselined count reports under --diff: {stdout}"
    );
    assert!(
        !stdout.contains("pre-existing"),
        "frozen findings aren't also counted as pre-existing: {stdout}"
    );
    // `--no-baseline` drops the file → the same findings shift to the
    // diff's pre-existing bucket.
    let out = lint_on(&m, &["--diff", m.to_str().unwrap(), "--no-baseline"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert!(
        common::stdout(&out).contains("pre-existing"),
        "without the file, the diff's pre-existing count reports"
    );
    // `check --lint --diff` reads the same file and lands on the same
    // partition — every suppressed rule reports its baselined count.
    let out = run(&[
        "check",
        "--manifest",
        m.to_str().unwrap(),
        "--lint",
        "--diff",
        m.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert!(
        common::stdout(&out).contains("baselined"),
        "check reports the baselined count too"
    );
}

#[test]
fn diff_counts_only_new_violations() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manifest_in(tmp.path());
    // Self-diff: every finding exists on the baseline side → nothing counts.
    let out = lint_on(&m, &["--diff", m.to_str().unwrap()]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "no new violations pass, stderr: {}",
        stderr(&out)
    );
    let stdout = stdout(&out);
    assert!(
        stdout.contains("No findings") && stdout.contains("pre-existing"),
        "the diff wording: {stdout}"
    );
}

// ---- --list-rules / --explain ----------------------------------------------

#[test]
fn list_rules_prints_one_row_per_registry_rule() {
    let tmp = tempfile::tempdir().unwrap();
    let out = run_in(tmp.path(), &["lint", "--list-rules"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "query mode needs no data source, stderr: {}",
        stderr(&out)
    );
    let stdout = stdout(&out);
    let rows: Vec<&str> = stdout
        .lines()
        .skip(1) // the header
        .filter(|l| !l.trim().is_empty())
        .collect();
    assert_eq!(
        rows.len(),
        dbtl::LintRule::ALL.len(),
        "one row per registry rule: {stdout}"
    );
    for rule in dbtl::LintRule::ALL {
        let row = rows
            .iter()
            .find(|r| r.starts_with(rule.name()))
            .unwrap_or_else(|| panic!("{} has a row: {stdout}", rule.name()));
        assert!(
            row.contains(rule.info().category.name()),
            "category column: {row}"
        );
        let expected = if rule.info().default_enabled {
            rule.info().default_severity.name()
        } else {
            // An opt-in rule lists as `off` — its registry severity only
            // shows once something enables it.
            "off"
        };
        assert!(
            row.contains(expected),
            "severity column shows the resolved default: {row}"
        );
        assert!(row.contains(rule.info().summary), "summary column: {row}");
    }
}

#[test]
fn list_rules_shows_configured_severities() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manifest_in(tmp.path());
    std::fs::write(
        tmp.path().join(".dbtl.yml"),
        "lint:\n  rules:\n    root_models: {severity: warn}\n    source_fanout: false\n",
    )
    .unwrap();
    // Query mode reads the config next to the data source but never loads
    // the data itself — --manifest only decides where .dbtl.yml lives.
    let out = lint_on(&m, &["--list-rules"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let stdout = stdout(&out);
    let row = |name: &str| {
        stdout
            .lines()
            .find(|l| l.starts_with(name))
            .unwrap_or_else(|| panic!("{name} row: {stdout}"))
    };
    assert!(row("root_models").contains("warn"), "warn severity shows");
    assert!(row("source_fanout").contains("off"), "off severity shows");
}

#[test]
fn explain_prints_the_registry_entry_and_effective_values() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manifest_in(tmp.path());
    std::fs::write(
        tmp.path().join(".dbtl.yml"),
        "lint:\n  rules:\n    model_fanout: {threshold: 3}\n",
    )
    .unwrap();
    let out = lint_on(&m, &["--explain", "model_fanout"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let stdout = stdout(&out);
    for heading in [
        "id: model_fanout",
        "category:",
        "severity:",
        "requires:",
        "Rationale:",
        "Example:",
        "Help:",
        "Params:",
        "Docs:",
    ] {
        assert!(
            stdout.contains(heading),
            "explain shows {heading}: {stdout}"
        );
    }
    // The param row carries the default and the current (configured) value.
    assert!(
        stdout.contains("default") && stdout.contains("current 3"),
        "param defaults and current values: {stdout}"
    );
    // The fix guidance is the registry's help, and the docs link anchors
    // at the rule's own id.
    assert!(
        stdout.contains(dbtl::LintRule::ModelFanout.info().help),
        "the Help: body: {stdout}"
    );
    assert!(
        stdout.contains("https://hytfjwr.github.io/dbtl/reference/lint-rules/#model_fanout"),
        "the Docs: URL: {stdout}"
    );
}

// ---- --preset / lint.preset / lint.categories --------------------------------

#[test]
fn preset_flag_narrows_the_rule_set() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manifest_in(tmp.path());
    // `minimal` runs only the error-default rules — the fixture's warn
    // findings disappear, the error rules still fire.
    let out = lint_on(&m, &["--preset", "minimal", "--format", "concise"]);
    let body = stdout(&out);
    assert!(
        !body.contains("warning["),
        "no warn findings under minimal: {body}"
    );
    assert!(
        body.contains("error["),
        "the error-default rules still run: {body}"
    );
    // `strict` is the full registry set — every standard finding still
    // fires, and the opt-in rules may add their own on top.
    let strict = lint_on(&m, &["--preset", "strict", "--format", "concise"]);
    let base = lint_on(&m, &["--format", "concise"]);
    let strict_body = stdout(&strict);
    let base_body = stdout(&base);
    for line in base_body
        .lines()
        .filter(|l| l.contains("warning[") || l.contains("error["))
    {
        assert!(
            strict_body.contains(line),
            "strict keeps every standard finding: {line}\n--- strict ---\n{strict_body}"
        );
    }
    // An unknown preset name is a usage error.
    let out = lint_on(&m, &["--preset", "bogus"]);
    assert_eq!(out.status.code(), Some(2), "stderr: {}", stderr(&out));
}

#[test]
fn preset_flag_beats_the_file_preset_and_rules_lift_through_it() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manifest_in(tmp.path());
    std::fs::write(tmp.path().join(".dbtl.yml"), "lint:\n  preset: minimal\n").unwrap();
    // The file's preset applies: only error findings.
    let out = lint_on(&m, &["--format", "concise"]);
    assert!(
        !stdout(&out).contains("warning["),
        "the file's minimal applies: {}",
        stdout(&out)
    );
    // `--preset` overrides the file — the warn findings come back.
    let out = lint_on(&m, &["--preset", "strict", "--format", "concise"]);
    assert!(
        stdout(&out).contains("warning["),
        "--preset beats the file: {}",
        stdout(&out)
    );
    // `--rules` lifts a preset-off rule: exactly the named rule's findings
    // run — the error-default rules' go off with everything else.
    let out = lint_on(&m, &["--rules", "source_fanout", "--format", "concise"]);
    let body = stdout(&out);
    assert!(
        body.contains("warning[source_fanout]"),
        "the named preset-off rule runs: {body}"
    );
    assert!(
        !body.contains("error["),
        "nothing else runs under --rules: {body}"
    );
}

#[test]
fn categories_config_enables_and_repins_a_whole_category() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manifest_in(tmp.path());
    // Under `minimal` + `sql: error`: the sql rules run at error (above the
    // preset), `select_star: false` stays off (per-rule above category).
    std::fs::write(
        tmp.path().join(".dbtl.yml"),
        "lint:\n  preset: minimal\n  categories:\n    sql: error\n  rules:\n    select_star: false\n",
    )
    .unwrap();
    let out = lint_on(&m, &["--format", "concise"]);
    let body = stdout(&out);
    assert!(
        !body.contains("select_star"),
        "the per-rule off beats the category enable: {body}"
    );
    assert!(
        !body.contains("warning["),
        "category error repins — no warns: {body}"
    );
}

#[test]
fn list_rules_shows_the_preset_columns_and_effective_state() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manifest_in(tmp.path());
    std::fs::write(tmp.path().join(".dbtl.yml"), "lint:\n  preset: minimal\n").unwrap();
    let out = lint_on(&m, &["--list-rules"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let table = stdout(&out);
    for col in [
        "DEFAULT", "SEVERITY", "ENABLED", "MINIMAL", "STANDARD", "STRICT",
    ] {
        assert!(
            table.lines().next().unwrap().contains(col),
            "header shows {col}: {table}"
        );
    }
    // Under the file's `minimal`: an error-default rule's effective
    // severity stays error; a warn-default rule resolves off.
    let row = |name: &str| {
        table
            .lines()
            .find(|l| l.starts_with(name))
            .unwrap_or_else(|| panic!("{name} row: {table}"))
    };
    let pk = row("missing_primary_key_tests");
    assert!(
        pk.contains(" error ") || pk.contains(" error"),
        "pk stays on: {pk}"
    );
    let roots = row("root_models");
    assert!(
        roots.contains(" off ") || roots.ends_with("off") || roots.contains("  off"),
        "root_models is off under minimal: {roots}"
    );
    // The effective column still shows the off, the preset columns the
    // static membership.
    assert!(
        row("root_models").contains("warn"),
        "default col shows warn"
    );
}

#[test]
fn explain_shows_the_off_state_under_a_preset() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manifest_in(tmp.path());
    let out = lint_on(&m, &["--preset", "minimal", "--explain", "root_models"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let body = stdout(&out);
    assert!(
        body.contains("severity: off"),
        "the effective severity is off under minimal: {body}"
    );
}

#[test]
fn check_preset_implies_lint_and_uses_the_same_set() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manifest_in(tmp.path());
    // `--preset` alone implies --lint — the gates are the minimal set only.
    let out = run(&[
        "check",
        "--manifest",
        m.to_str().unwrap(),
        "--preset",
        "minimal",
        "--format",
        "concise",
    ]);
    let body = stdout(&out);
    assert!(
        body.contains("missing_primary_key_tests"),
        "the lint gates ran: {body}"
    );
    assert!(
        !body.contains("warning["),
        "only the error-default rules ran: {body}"
    );
    // The file's preset/categories apply through check too — minimal +
    // sql at error, select_star off.
    std::fs::write(
        tmp.path().join(".dbtl.yml"),
        "lint:\n  preset: minimal\n  categories:\n    sql: error\n  rules:\n    select_star: false\n",
    )
    .unwrap();
    let out = run(&[
        "check",
        "--manifest",
        m.to_str().unwrap(),
        "--lint",
        "--format",
        "concise",
    ]);
    let body = stdout(&out);
    assert!(
        !body.contains("select_star"),
        "the per-rule off holds: {body}"
    );
    assert!(
        !body.contains("warning["),
        "the sql category runs at error: {body}"
    );
}

// ---- text / json output and --quiet -----------------------------------------

#[test]
fn json_output_is_machine_readable_and_stdout_clean() {
    let m = fixture_manifest();
    let out = lint_on(&m, &["--format", "json"]);
    assert_eq!(out.status.code(), Some(1), "stderr: {}", stderr(&out));
    let stdout = stdout(&out);
    let json: serde_json::Value =
        serde_json::from_str(&stdout).expect("stdout is pure JSON — no log lines mixed in");
    assert_eq!(json["schema"], "dbtl.report/v1", "the schema marker");
    for key in ["tool_version", "project", "scope", "summary"] {
        assert!(json.get(key).is_some(), "report carries {key}");
    }
    let gates = json["gates"].as_array().expect("gates array");
    assert!(!gates.is_empty(), "gates present");
    let findings: Vec<&serde_json::Value> = gates
        .iter()
        .flat_map(|g| {
            g["findings"]
                .as_array()
                .map(|a| a.iter())
                .unwrap_or_default()
        })
        .collect();
    assert!(!findings.is_empty(), "findings present");
    for f in &findings {
        for key in [
            "rule",
            "node_uid",
            "related",
            "severity",
            "baselined",
            "message",
            "location",
        ] {
            assert!(f.get(key).is_some(), "finding carries {key}: {f}");
        }
    }
    let summary = &json["summary"];
    for key in ["errors", "warnings", "baselined", "skipped"] {
        assert!(summary.get(key).is_some(), "summary carries {key}");
    }
    assert!(summary["errors"].as_u64().unwrap() > 0, "errors counted");
}

#[test]
fn quiet_suppresses_stdout_but_keeps_the_exit_code() {
    let m = fixture_manifest();
    let out = lint_on(&m, &["--quiet"]);
    assert_eq!(out.status.code(), Some(1), "stderr: {}", stderr(&out));
    assert!(out.stdout.is_empty(), "stdout is silent under --quiet");
    // …even for a passing run (the exit code carries the verdict).
    let out = lint_on(&m, &["--quiet", "--fail-on", "never"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert!(out.stdout.is_empty());
}

#[test]
fn text_output_is_deterministic_across_runs() {
    let m = fixture_manifest();
    let a = lint_on(&m, &[]);
    let b = lint_on(&m, &[]);
    assert_eq!(a.stdout, b.stdout, "same input → byte-identical stdout");
    // One annotated block per counted finding — `severity[rule]: message`
    // over a position line + fix footer.
    let stdout = stdout(&a);
    assert!(
        stdout.contains("error[missing_primary_key_tests]:"),
        "finding blocks: {stdout}"
    );
}

#[test]
fn no_format_invents_a_line_one_for_file_scoped_findings() {
    // A `.sql` (or unreadable `.yml`) finding names its file only — the
    // human formats never guess line 1 (SARIF/codeclimate's required
    // stand-ins are the documented exception, covered by their own
    // tests).
    let m = fixture_manifest();
    let text = stdout(&lint_on(&m, &["--format", "text"]));
    assert!(
        !text.contains(".sql:1") && !text.contains(".yml:1"),
        "no :1 anchor in text: {text}"
    );
    let github = stdout(&lint_on(&m, &["--format", "github"]));
    assert!(
        !github.contains("line=1,") && !github.contains(",line=1"),
        "no line=1 prop in github annotations: {github}"
    );
    let json = stdout(&lint_on(&m, &["--format", "json"]));
    assert!(
        !json.contains("\"line\":1") && !json.contains("\"line\": 1"),
        "no \"line\": 1 in the json report"
    );
}

// ---- check shares the same gate semantics ----------------------------------

#[test]
fn check_lint_gate_is_severity_aware() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manifest_in(tmp.path());
    // `never`: every tripped gate WARNs instead of FAILing — the coverage
    // shortfall (fixture isn't 100% tested) included.
    let out = run(&[
        "check",
        "--manifest",
        m.to_str().unwrap(),
        "--lint",
        "--coverage-min",
        "100",
        "--fail-on",
        "never",
    ]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "never reports without failing, stderr: {}",
        stderr(&out)
    );
    let stdout = stdout(&out);
    assert!(
        stdout.lines().any(|l| l.starts_with("WARN coverage")),
        "coverage demoted to WARN: {stdout}"
    );
    assert!(
        stdout.lines().any(|l| l.starts_with("WARN lint ")),
        "lint rules demoted to WARN: {stdout}"
    );
    assert!(!stdout.contains("FAIL"), "no FAIL lines remain: {stdout}");

    // `warn` fails on warnings: a warn-severity rule trips it.
    std::fs::write(
        tmp.path().join(".dbtl.yml"),
        "lint:\n  rules:\n    direct_join_to_source: {severity: warn}\n    multiple_sources_joined: {severity: warn}\n    source_fanout: {severity: warn}\n    model_fanout: {severity: warn}\n    rejoining_upstream: {severity: warn}\n    missing_primary_key_tests: {severity: warn}\n",
    )
    .unwrap();
    let out = run(&["check", "--manifest", m.to_str().unwrap(), "--lint"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "warn-only findings pass under the default, stderr: {}",
        stderr(&out)
    );
    let text = common::stdout(&out);
    assert!(text.contains("WARN lint "), "WARN line: {text}");
    let out = run(&[
        "check",
        "--manifest",
        m.to_str().unwrap(),
        "--lint",
        "--fail-on",
        "warn",
    ]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "warn gates under --fail-on warn, stderr: {}",
        stderr(&out)
    );
    assert!(common::stdout(&out).contains("FAIL lint "), "FAIL line");
}

#[test]
fn check_json_carries_warn_statuses_and_finding_fields() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manifest_in(tmp.path());
    std::fs::write(
        tmp.path().join(".dbtl.yml"),
        "lint:\n  rules:\n    direct_join_to_source: {severity: warn}\n    multiple_sources_joined: {severity: warn}\n    source_fanout: {severity: warn}\n    model_fanout: {severity: warn}\n    rejoining_upstream: {severity: warn}\n    missing_primary_key_tests: {severity: warn}\n",
    )
    .unwrap();
    let out = run(&[
        "check",
        "--manifest",
        m.to_str().unwrap(),
        "--lint",
        "--format",
        "json",
    ]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let json: serde_json::Value = serde_json::from_str(&stdout(&out)).expect("stdout is pure JSON");
    assert!(
        json["summary"]["warnings"].as_u64().unwrap_or(0) > 0,
        "WARN gates count in the summary: {json}"
    );
    let gates = json["gates"].as_array().unwrap();
    let lint_warn = gates
        .iter()
        .find(|g| g["id"].as_str().is_some_and(|n| n.starts_with("lint:")) && g["status"] == "warn")
        .expect("a warn-status lint gate exists");
    let finding = &lint_warn["findings"].as_array().unwrap()[0];
    for key in [
        "severity",
        "baselined",
        "location",
        "rule",
        "node_uid",
        "related",
    ] {
        assert!(
            finding.get(key).is_some(),
            "finding carries the new fields ({key}): {finding}"
        );
    }
}

// ---- requirement-aware skipping ---------------------------------------------

/// A catalog.json declaring every column of `uid`; written next to `manifest`
/// so the sibling auto-detect finds it.
fn catalog_in(dir: &Path, manifest: &Path) {
    let m: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(manifest).unwrap()).unwrap();
    let mut nodes = serde_json::Map::new();
    for (uid, node) in m["nodes"].as_object().unwrap() {
        if node["resource_type"] != "model" || node["columns"].as_object().is_none() {
            continue;
        }
        let cols: serde_json::Map<String, serde_json::Value> = node["columns"]
            .as_object()
            .unwrap()
            .keys()
            .map(|c| (c.clone(), serde_json::json!({"type": "TEXT"})))
            .collect();
        nodes.insert(uid.clone(), serde_json::json!({"columns": cols}));
    }
    std::fs::write(
        dir.join("catalog.json"),
        serde_json::json!({"nodes": nodes}).to_string(),
    )
    .unwrap();
}

#[test]
fn catalog_rules_skip_without_a_catalog_and_report_with_one() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manifest_in(tmp.path());

    // No catalog.json beside the manifest → the three catalog-backed rules
    // report as SKIP gates instead of running — never a failure.
    let out = lint_on(&m, &["--fail-on", "never"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.contains("3 skipped (need --catalog)"),
        "the skipped-rule tally lands on the summary line: {text}"
    );

    // A sibling catalog.json is auto-detected → all three rules evaluate.
    catalog_in(tmp.path(), &m);
    let out = lint_on(&m, &["--fail-on", "never"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert!(
        !stdout(&out).contains("skipped"),
        "with a catalog nothing skips: {}",
        stdout(&out)
    );
}

#[test]
fn check_reports_skipped_lint_rules_as_skip_rows() {
    let m = fixture_manifest();
    // No catalog sibling → SKIP lint <rule>: <reason>, exit per findings only.
    let out = run(&[
        "check",
        "--manifest",
        m.to_str().unwrap(),
        "--lint",
        "--fail-on",
        "never",
    ]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "skips never fail the run, stderr: {}",
        stderr(&out)
    );
    let text = stdout(&out);
    assert!(
        text.contains("SKIP lint warehouse_type_drift:"),
        "the SKIP verdict line: {text}"
    );

    // The same shape in JSON: a `lint:` gate entry with status `skip`.
    let out = run(&[
        "check",
        "--manifest",
        m.to_str().unwrap(),
        "--lint",
        "--format",
        "json",
    ]);
    let json: serde_json::Value =
        serde_json::from_str(&stdout(&out)).expect("check stdout is pure JSON");
    let skip = json["gates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"].as_str() == Some("lint:warehouse_type_drift") && c["status"] == "skip")
        .expect("a skip-status lint gate exists");
    assert!(
        skip["message"].as_str().is_some_and(|s| !s.is_empty()),
        "the skip carries its reason: {skip}"
    );

    // `lint --format json` reports the same skip gates — and the summary
    // counts them as skipped, never as failures.
    let out = lint_on(&m, &["--format", "json", "--fail-on", "never"]);
    let json: serde_json::Value =
        serde_json::from_str(&stdout(&out)).expect("lint stdout is pure JSON");
    let gates = json["gates"].as_array().expect("gates array");
    assert!(
        gates
            .iter()
            .any(|g| g["id"] == "lint:warehouse_type_drift" && g["status"] == "skip"),
        "lint JSON carries the skip gate: {json}"
    );
    assert!(
        json["summary"]["skipped"].as_u64().unwrap() >= 3,
        "the summary counts skipped gates: {json}"
    );
}

#[test]
fn lint_and_docs_accept_the_catalog_and_dialect_flags() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manifest_in(tmp.path());
    catalog_in(tmp.path(), &m);
    let cat = tmp.path().join("catalog.json");
    let docs_dir = tmp.path().join("docs");
    for args in [
        vec![
            "lint",
            "--manifest",
            m.to_str().unwrap(),
            "--catalog",
            cat.to_str().unwrap(),
            "--sql-dialect",
            "snowflake",
        ],
        vec![
            "check",
            "--manifest",
            m.to_str().unwrap(),
            "--lint",
            "--catalog",
            cat.to_str().unwrap(),
        ],
        vec![
            "docs",
            "--manifest",
            m.to_str().unwrap(),
            "--out",
            docs_dir.to_str().unwrap(),
            "--catalog",
            cat.to_str().unwrap(),
            "--sql-dialect",
            "snowflake",
            "--quiet",
        ],
    ] {
        let out = run(&args);
        assert_ne!(
            out.status.code(),
            Some(2),
            "{args:?} is accepted (the flags feed the SQL/catalog rules), stderr: {}",
            stderr(&out)
        );
    }
}

#[test]
fn check_diff_marks_pre_existing_findings() {
    let m = fixture_manifest();
    let out = run(&[
        "check",
        "--manifest",
        m.to_str().unwrap(),
        "--lint",
        "--diff",
        m.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert!(
        stdout(&out).contains("pre-existing"),
        "self-diff suppresses every finding: {}",
        stdout(&out)
    );
}

// ---- finding locations: the yml file + line ---------------------------------

/// A tiny source-mode project in `dir`: one documented model with two
/// undescribed columns (so `undocumented_columns` fires on the first one).
/// `models/schema.yml` line numbers are pinned by the write below.
fn column_project(dir: &Path) -> PathBuf {
    let root = dir.join("proj");
    std::fs::create_dir_all(root.join("models")).unwrap();
    std::fs::write(
        root.join("dbt_project.yml"),
        "name: p\nversion: \"1.0.0\"\nconfig-version: 2\n",
    )
    .unwrap();
    std::fs::write(root.join("models/m.sql"), "select 1\n").unwrap();
    // line 7 is `- name: id`, the first undescribed column.
    std::fs::write(
        root.join("models/schema.yml"),
        "version: 2\n\nmodels:\n  - name: m\n    description: documented\n    columns:\n      - name: id\n      - name: amt\n",
    )
    .unwrap();
    root
}

#[test]
fn lint_prints_the_yml_line_and_column_for_column_findings() {
    let tmp = tempfile::tempdir().unwrap();
    let root = column_project(tmp.path());
    let out = run(&[
        "lint",
        "--source",
        root.to_str().unwrap(),
        "--rules",
        "undocumented_columns",
    ]);
    let stdout = stdout(&out);
    // `- name: id` is line 7 and the `id` value sits at column 15.
    assert!(
        stdout.contains("models/schema.yml:7:15"),
        "the column finding prints the declaring yml + its span: {stdout}"
    );
    assert!(
        stdout.contains("undocumented_columns"),
        "the rule id shows: {stdout}"
    );
}

#[test]
fn check_json_findings_carry_the_yml_span_and_metadata() {
    let tmp = tempfile::tempdir().unwrap();
    let root = column_project(tmp.path());
    let out = run(&[
        "check",
        "--source",
        root.to_str().unwrap(),
        "--lint",
        "--rules",
        "undocumented_columns",
        "--format",
        "json",
    ]);
    let json: serde_json::Value =
        serde_json::from_str(&stdout(&out)).expect("check stdout is pure JSON");
    let finding = json["gates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == "lint:undocumented_columns")
        .and_then(|g| g["findings"].as_array().and_then(|a| a.first()))
        .expect("an undocumented_columns finding exists");
    assert_eq!(
        finding["location"],
        serde_json::json!({
            "file": "models/schema.yml",
            "line": 7,
            "column": 15,
            "end_line": 7,
            "end_column": 17,
        }),
        "the `- name: id` value's whole span: {finding}"
    );
    assert_eq!(finding["label"], "declared here");
    assert_eq!(
        finding["help"],
        dbtl::LintRule::UndocumentedColumns.info().help,
        "the effective help serializes"
    );
    assert_eq!(
        finding["docs_url"],
        "https://hytfjwr.github.io/dbtl/reference/lint-rules/#undocumented_columns"
    );
}

// ---- SQL-rule positions: findings underline the offending SQL -----------------

#[test]
fn lint_select_star_points_at_the_wildcard_in_the_model_file() {
    // `fct_orders`'s `o.*` — the expected line/column is COMPUTED from the
    // fixture (never a hardcoded line number), so the test survives edits
    // that move lines around.
    let file = PathBuf::from(SAMPLE_PROJECT).join("models/marts/fct_orders.sql");
    let raw = std::fs::read_to_string(&file).unwrap();
    let at = raw.find("o.*").expect("fct_orders selects o.*");
    let line = raw[..at].matches('\n').count() + 1;
    let column = raw[..at].rsplit('\n').next().unwrap().chars().count() + 1;

    let out = run(&["lint", "--source", SAMPLE_PROJECT, "--rules", "select_star"]);
    let stdout = stdout(&out);
    assert!(
        stdout.contains(&format!("models/marts/fct_orders.sql:{line}:{column}")),
        "the finding anchors at the wildcard (computed {line}:{column}): {stdout}"
    );

    // JSON carries the full span + the annotation label.
    let out = run(&[
        "lint",
        "--source",
        SAMPLE_PROJECT,
        "--rules",
        "select_star",
        "--format",
        "json",
    ]);
    let json: serde_json::Value =
        serde_json::from_str(&common::stdout(&out)).expect("lint stdout is pure JSON");
    let finding = json["gates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == "lint:select_star")
        .and_then(|g| {
            g["findings"].as_array().and_then(|a| {
                a.iter()
                    .find(|f| f["node_uid"] == "model.sample.fct_orders")
            })
        })
        .expect("a select_star finding on fct_orders");
    assert_eq!(
        finding["location"],
        serde_json::json!({
            "file": "models/marts/fct_orders.sql",
            "line": line,
            "column": column,
            "end_line": line,
            "end_column": column + 3,
        }),
        "the `o.*` span — end exclusive: {finding}"
    );
    assert_eq!(finding["label"], "wildcard");
}

// ---- unknown_column_reference: the name traps that aren't columns -----------

#[test]
fn unknown_column_reference_skips_date_parts_aliases_and_unnest_names() {
    // Three name-space traps that aren't upstream columns: date/time
    // part keywords inside date fns (`dateadd(day, …)`), a same-SELECT
    // alias in the row-shaping tail (`where c`), and an `UNNEST`'s table
    // alias standing for its value column. Only genuinely missing
    // columns (`payload`, `zzz`) still flag.
    let tmp = tempfile::tempdir().unwrap();
    let root = common::write_project(
        tmp.path(),
        &[
            (
                "dbt_project.yml",
                "name: v\nversion: \"1.0.0\"\nconfig-version: 2\n",
            ),
            ("models/base.sql", "select 1 as id\n"),
            (
                "models/schema.yml",
                "version: 2\n\nmodels:\n  - name: base\n    config:\n      contract:\n        enforced: true\n    columns:\n      - name: id\n        data_type: int\n      - name: d\n        data_type: date\n      - name: a\n        data_type: int\n      - name: b\n        data_type: int\n",
            ),
            (
                "models/m_parts.sql",
                "select id, dateadd(day, 1, d) as d1, date_trunc(month, d) as d2\nfrom {{ ref('base') }}\n",
            ),
            (
                "models/m_alias.sql",
                "select id, a + b as c from {{ ref('base') }} where c > 2\n",
            ),
            (
                "models/m_unnest.sql",
                "select b.id, x from {{ ref('base') }} b cross join unnest(b.payload) as x\n",
            ),
            (
                "models/m_missing.sql",
                "select id, zzz from {{ ref('base') }}\n",
            ),
        ],
    );
    for dialect in ["generic", "snowflake"] {
        let out = run(&[
            "lint",
            "--source",
            root.to_str().unwrap(),
            "--rules",
            "unknown_column_reference",
            "--sql-dialect",
            dialect,
        ]);
        let stdout = stdout(&out);
        // The part words, the select alias, and the unnest alias never
        // name an upstream column.
        for needle in ["base.day", "base.month", "base.c", "base.x"] {
            assert!(
                !stdout.contains(needle),
                "{dialect}: {needle} must not flag:\n{stdout}"
            );
        }
        // True positives stay: `payload` and `zzz` really don't exist.
        for needle in ["base.payload", "base.zzz"] {
            assert!(
                stdout.contains(needle),
                "{dialect}: {needle} must still flag:\n{stdout}"
            );
        }
        assert!(
            stdout.contains("m_missing.sql"),
            "{dialect}: the missing column's file shows:\n{stdout}"
        );
    }
}

// ---- the SQL rules' judged-but-clean shapes --------------------------------

#[test]
fn sql_rules_skip_non_relations_derived_names_and_statementless_models() {
    // The false-positive classes the SQL rules decline, side by side
    // with the violations that must still flag:
    //  - un-aliased expressions sharing a shape-derived name (`sum`/`sum`)
    //    collide only on Postgres-family dialects — Generic stays quiet,
    //    an explicit `a as x, b as x` still flags;
    //  - `CROSS JOIN` is the intentional product spelling, `t.arr` after
    //    `t` binds is a correlated column read, `'file'` is an explicit
    //    external read — none is a product, `from a, b` still is;
    //  - `dual`, `information_schema` (dots inside one quoted name too),
    //    a file literal, and `t.arr` name no relation — `raw.orders` does;
    //  - `OFFSET` alone never bounds an `ORDER BY`;
    //  - a `{{ config() }}`-only model parses to zero statements — judged
    //    empty, not "unparsable".
    let tmp = tempfile::tempdir().unwrap();
    let root = common::write_project(
        tmp.path(),
        &[
            (
                "dbt_project.yml",
                "name: v\nversion: \"1.0.0\"\nconfig-version: 2\n",
            ),
            ("models/base.sql", "select 1 as id, 1 as a, 2 as b\n"),
            (
                "models/m_dup_exprs.sql",
                "select id, sum(a), sum(b) from {{ ref('base') }} group by id\n",
            ),
            (
                "models/m_dup_alias.sql",
                "select a as x, b as x from {{ ref('base') }}\n",
            ),
            (
                "models/m_cross.sql",
                "select a.id as ax, b.id as bx from {{ ref('base') }} a cross join {{ ref('base') }} b\n",
            ),
            (
                "models/m_comma.sql",
                "select a.id as ax, b.id as bx from {{ ref('base') }} a, {{ ref('base') }} b\n",
            ),
            (
                "models/m_corr.sql",
                "select t.id, x from {{ ref('base') }} t, t.arr as x\n",
            ),
            (
                "models/m_is.sql",
                "select * from `proj.us.INFORMATION_SCHEMA.JOBS`\n",
            ),
            ("models/m_dual.sql", "select 1 from dual\n"),
            ("models/m_file.sql", "select * from 'data/x.parquet'\n"),
            ("models/m_real.sql", "select * from raw.orders\n"),
            (
                "models/m_offset.sql",
                "select * from {{ ref('base') }} order by id offset 2\n",
            ),
            (
                "models/m_config.sql",
                "{{ config(materialized='view') }}\n",
            ),
            ("models/m_broken.sql", "select from where or\n"),
        ],
    );
    let out = run(&[
        "lint",
        "--source",
        root.to_str().unwrap(),
        "--rules",
        "duplicate_output_columns,cartesian_join,hard_coded_references,order_by_without_limit",
        "--format",
        "concise",
    ]);
    let stdout = stdout(&out);
    for needle in [
        // The real findings survive.
        "m_dup_alias.sql",
        "duplicate output column: x",
        "m_comma joins without a join condition: base b",
        "m_real reads relation without ref()/source(): raw.orders",
        "m_offset's final query has ORDER BY but no LIMIT",
        // …and only truly unparsable SQL is reported as skipped.
        "unparsable SQL): m_broken",
    ] {
        assert!(stdout.contains(needle), "expected {needle:?}:\n{stdout}");
    }
    for absent in [
        "m_dup_exprs",
        "m_cross",
        "m_corr",
        "m_is",
        "m_dual",
        "m_file",
        "m_config",
    ] {
        assert!(
            !stdout.contains(absent),
            "{absent} must not appear:\n{stdout}"
        );
    }
}

// ---- --select: findings restricted to the selected nodes ---------------------

#[test]
fn lint_select_restricts_findings_to_the_selection() {
    // naming_conventions fires on agg_country_orders / cll_demo /
    // cll_syntax project-wide. `--select fct_*` picks none of them → the
    // rule passes; `--select cll_demo` keeps exactly its one finding.
    let m = sample_manifest_path();
    let out = lint_on(&m, &["--rules", "naming_conventions", "--select", "fct_*"]);
    assert!(
        out.status.success(),
        "no fct_* node violates the prefix rule, stderr: {}",
        stderr(&out)
    );
    assert!(stdout(&out).contains("No findings"));

    let out = lint_on(
        &m,
        &["--rules", "naming_conventions", "--select", "cll_demo"],
    );
    // naming_conventions reports at warn — the finding prints but can't
    // fail the run under the default fail_on=error.
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let stdout = stdout(&out);
    assert!(
        stdout.contains("warning[naming_conventions]:") && stdout.contains("cll_demo"),
        "only the selected node's finding, got: {stdout}"
    );
    assert!(!stdout.contains("agg_country_orders"), "{stdout}");
}

#[test]
fn lint_select_empty_match_warns_and_reports_zero_findings() {
    let m = sample_manifest_path();
    let out = lint_on(&m, &["--select", "no_such_node"]);
    assert!(
        out.status.success(),
        "zero findings can't fail, stderr: {}",
        stderr(&out)
    );
    assert!(
        stderr(&out).contains("matched no nodes"),
        "the empty-selection warning: {}",
        stderr(&out)
    );
}

#[test]
fn lint_select_usage_errors() {
    let m = sample_manifest_path();
    // A malformed spec is a usage error — before the data load.
    let out = lint_on(&m, &["--select", "foo:bar"]);
    assert_eq!(out.status.code(), Some(2), "stderr: {}", stderr(&out));
    assert!(stderr(&out).contains("foo:bar"), "stderr: {}", stderr(&out));

    // `state:` without `--diff` — same usage class.
    let out = lint_on(&m, &["--select", "state:modified"]);
    assert_eq!(out.status.code(), Some(2), "stderr: {}", stderr(&out));
    assert!(stderr(&out).contains("--diff"), "stderr: {}", stderr(&out));
}

#[test]
fn lint_select_conflicts_with_the_query_and_baseline_modes() {
    // --select narrows a lint RUN — the frozen-baseline write path and the
    // query modes don't produce a findings set to narrow, so pairing them
    // is a usage error rather than a silently ignored flag.
    let m = sample_manifest_path();
    for extra in [
        vec!["--select", "fct_*", "--write-baseline"],
        vec!["--select", "fct_*", "--list-rules"],
        vec!["--select", "fct_*", "--explain", "naming_conventions"],
    ] {
        let out = lint_on(&m, &extra);
        assert_eq!(
            out.status.code(),
            Some(2),
            "{extra:?} is a usage error, stderr: {}",
            stderr(&out)
        );
    }
}

#[test]
fn dbtl_yml_exclude_specs_are_validated_as_selectors() {
    // A rule `exclude:` entry is a selector — a malformed one fails the
    // config load loudly (usage), it doesn't silently exclude nothing.
    let tmp = tempfile::tempdir().unwrap();
    let m = manifest_in(tmp.path());
    std::fs::write(
        tmp.path().join(".dbtl.yml"),
        "lint:\n  rules:\n    naming_conventions:\n      exclude: [\"foo:bar\"]\n",
    )
    .unwrap();
    let out = lint_on(&m, &[]);
    assert_eq!(
        out.status.code(),
        Some(2),
        "a malformed exclude spec is fatal, stderr: {}",
        stderr(&out)
    );
    let err = stderr(&out);
    assert!(
        err.contains("naming_conventions") && err.contains("foo:bar"),
        "the rule and the bad spec are named: {err}"
    );
}

#[test]
fn dbtl_yml_exclude_selectors_suppress_matching_findings() {
    // The same grammar narrows the exclusion: a `path:`-scoped exclude
    // drops the marts naming violations the rule would report.
    let tmp = tempfile::tempdir().unwrap();
    let m = manifest_in(tmp.path());
    std::fs::copy(sample_manifest_path(), &m).unwrap();
    std::fs::write(
        tmp.path().join(".dbtl.yml"),
        "lint:\n  rules:\n    naming_conventions:\n      exclude: [\"path:models/marts\"]\n",
    )
    .unwrap();
    let out = lint_on(&m, &["--rules", "naming_conventions"]);
    assert!(
        out.status.success(),
        "every naming violation sits under marts/, stderr: {}",
        stderr(&out)
    );
}

// ---- suppression: reasons and --show-suppressed -----------------------------

/// Two parentless models — two `root_models` findings; `a`'s schema.yml
/// carries `meta.dbtl.ignore` in the map form with a reason.
fn suppression_project(dir: &Path) -> PathBuf {
    common::write_project(
        dir,
        &[
            (
                "dbt_project.yml",
                "name: v\nversion: \"1.0.0\"\nconfig-version: 2\n",
            ),
            ("models/a.sql", "select 1 as id\n"),
            ("models/b.sql", "select 1 as id\n"),
            (
                "models/schema.yml",
                "version: 2\n\nmodels:\n  - name: a\n    meta:\n      dbtl:\n        ignore: {root_models: staging stub}\n",
            ),
        ],
    )
}

#[test]
fn show_suppressed_lists_the_reason_and_never_gates() {
    let tmp = tempfile::tempdir().unwrap();
    let root = suppression_project(tmp.path());
    let lint = |extra: &[&str]| {
        let mut args: Vec<&str> = vec![
            "lint",
            "--source",
            root.to_str().unwrap(),
            "--rules",
            "root_models",
            // `root_models` warnings only gate under `--fail-on warn`.
            "--fail-on",
            "warn",
        ];
        args.extend_from_slice(extra);
        run(&args)
    };
    // Without the flag only `b` lists — `a`'s finding exists only as the
    // suppressed summary line.
    let out = lint(&[]);
    assert_eq!(out.status.code(), Some(1), "stderr: {}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("b.sql"), "the live finding lists: {text}");
    assert!(
        text.contains("suppressed") && text.contains("meta.dbtl.ignore"),
        "the suppressed count + mechanism report: {text}"
    );
    assert!(
        !text.contains("a.sql") && !text.contains("staging stub"),
        "the suppressed finding itself stays hidden: {text}"
    );
    // With the flag `a` lists too — marked, with the recorded reason —
    // and it still doesn't count.
    let out = lint(&["--show-suppressed"]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "suppressed findings never gate, stderr: {}",
        stderr(&out)
    );
    let text = stdout(&out);
    assert!(
        text.contains("suppressed: meta.dbtl.ignore — staging stub"),
        "the marker names mechanism + reason: {text}"
    );
    // Exclude the other model by object spec → nothing counts → pass.
    std::fs::write(
        root.join(".dbtl.yml"),
        "lint:\n  rules:\n    root_models:\n      exclude: [{select: b, reason: legacy}]\n",
    )
    .unwrap();
    let out = lint(&["--show-suppressed"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "all findings suppressed → pass, stderr: {}",
        stderr(&out)
    );
    let text = stdout(&out);
    assert!(
        text.contains("2 findings suppressed"),
        "both mechanisms counted: {text}"
    );
    assert!(
        text.contains("suppressed: exclude — legacy"),
        "the exclude spec's reason renders: {text}"
    );
}

#[test]
fn suppressed_findings_carry_the_structured_fields_in_json() {
    // `unused_models` fires exactly once on the fixture — an object-form
    // exclude spec suppresses it with a reason.
    let tmp = tempfile::tempdir().unwrap();
    let m = manifest_in(tmp.path());
    std::fs::write(
        tmp.path().join(".dbtl.yml"),
        "lint:\n  rules:\n    unused_models:\n      exclude: [{select: \"int_shoppers__combined\", reason: \"kept for a downstream spike\"}]\n",
    )
    .unwrap();
    // The count alone — nothing else — is already there without the flag.
    let out = lint_on(&m, &["--rules", "unused_models", "--format", "json"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let json: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(
        json["summary"]["suppressed"],
        serde_json::json!({
            "total": 1,
            "by": {"meta": 0, "exclude": 1},
            "without_reason": 0,
        }),
        "the suppressed summary: {}",
        json["summary"]
    );
    // Under --show-suppressed the finding lists and carries the mechanism
    // + reason; nothing else about the finding shape changes.
    let out = lint_on(
        &m,
        &[
            "--rules",
            "unused_models",
            "--format",
            "json",
            "--show-suppressed",
        ],
    );
    let json: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    let suppressed: Vec<&serde_json::Value> = json["gates"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|g| {
            g["findings"]
                .as_array()
                .map(|a| a.iter())
                .unwrap_or_default()
        })
        .filter(|f| f["suppressed"] == true)
        .collect();
    assert_eq!(suppressed.len(), 1, "the suppressed finding lists");
    let f = suppressed[0];
    assert_eq!(f["suppression"]["by"], "exclude", "{f}");
    assert_eq!(
        f["suppression"]["reason"], "kept for a downstream spike",
        "{f}"
    );
    // `check --lint` takes the flag too — same findings, same summary.
    let out = run(&[
        "check",
        "--manifest",
        m.to_str().unwrap(),
        "--lint",
        "--rules",
        "unused_models",
        "--format",
        "json",
        "--show-suppressed",
    ]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let json: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(
        json["summary"]["suppressed"]["total"], 1,
        "check reports the same suppressed count"
    );
}

#[test]
fn json_summary_names_the_unparsable_models() {
    // The text summary's third line counts models the SQL rules couldn't
    // parse — the JSON summary carries the same set by name.
    let tmp = tempfile::tempdir().unwrap();
    let root = common::write_project(
        tmp.path(),
        &[
            (
                "dbt_project.yml",
                "name: v\nversion: \"1.0.0\"\nconfig-version: 2\n",
            ),
            ("models/ok.sql", "select 1 as id\n"),
            ("models/m_broken.sql", "select from where or\n"),
        ],
    );
    let out = run(&[
        "lint",
        "--source",
        root.to_str().unwrap(),
        "--rules",
        "select_star",
        "--format",
        "json",
    ]);
    let json: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    // The additive `reasons` map keys the same display names to the
    // failure the parse recorded.
    assert_eq!(json["summary"]["unparsed_models"]["count"], 1);
    assert_eq!(
        json["summary"]["unparsed_models"]["names"],
        serde_json::json!(["m_broken"]),
        "the unparsable set lists by name: {}",
        json["summary"]
    );
    assert_eq!(
        json["summary"]["unparsed_models"]["reasons"],
        serde_json::json!({"m_broken": "parse error at 1:13: Expected: table name, found: where"}),
        "each name carries its parse-failure reason: {}",
        json["summary"]
    );
}

// ---- unparsable_sql (opt-in) ------------------------------------------------

/// A scratch project with one clean model, one unparsable one, and a
/// Python model (its body isn't SQL — out of the rule's scope entirely).
fn unparsable_project(dir: &Path) -> PathBuf {
    common::write_project(
        dir,
        &[
            (
                "dbt_project.yml",
                "name: v\nversion: \"1.0.0\"\nconfig-version: 2\n",
            ),
            ("models/ok.sql", "select 1 as id\n"),
            ("models/m_broken.sql", "select from where or\n"),
            (
                "models/m_py.py",
                "def model(dbt, session):\n    return dbt.ref('ok')\n",
            ),
        ],
    )
}

#[test]
fn unparsable_sql_reports_one_finding_per_skipped_model() {
    // `--rules unparsable_sql` alone flags the broken model once, the
    // summary tally still counts it, and the finding anchors at the
    // model file only — the reason's position indexes into the rendered
    // text, never claimed back on the source.
    let tmp = tempfile::tempdir().unwrap();
    let root = unparsable_project(tmp.path());
    let lint = |extra: &[&str]| {
        let mut args: Vec<&str> = vec![
            "lint",
            "--source",
            root.to_str().unwrap(),
            "--rules",
            "unparsable_sql",
        ];
        args.extend_from_slice(extra);
        run(&args)
    };
    let out = lint(&["--format", "text", "--color", "never"]);
    let text = stdout(&out);
    assert!(
        text.contains(
            "warning[unparsable_sql]: m_broken was skipped by SQL rules: \
             parse error at 1:13: Expected: table name, found: where"
        ),
        "one finding names the model and the parse reason: {text}"
    );
    assert!(
        text.contains("--> models/m_broken.sql"),
        "the position is the file alone: {text}"
    );
    assert!(
        !text.contains("m_py"),
        "the python model is out of scope: {text}"
    );
    // The summary line the rule feeds is the same one any SQL rule fills.
    assert!(
        text.contains(
            "1 model skipped SQL rules (unparsable SQL): \
             m_broken (parse error at 1:13: Expected: table name, found: where)"
        ),
        "the tally is unchanged: {text}"
    );
    // JSON carries the same finding — file-only — next to the same tally.
    let json: serde_json::Value =
        serde_json::from_str(&stdout(&lint(&["--format", "json"]))).unwrap();
    assert_eq!(
        json["summary"]["unparsed_models"]["reasons"],
        serde_json::json!({"m_broken": "parse error at 1:13: Expected: table name, found: where"}),
        "the finding and the tally share one reason: {}",
        json["summary"]
    );
    let f = json["gates"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|g| g["findings"].as_array().into_iter().flatten())
        .find(|f| f["rule"] == "unparsable_sql")
        .expect("the finding lists in json");
    assert_eq!(f["location"]["file"], "models/m_broken.sql");
    assert!(
        f["location"].get("line").is_none() && f["location"].get("column").is_none(),
        "no guessed source position: {f}"
    );
    // SARIF lists it too — at the file, with the required startLine: 1
    // fallback code scanning needs and no column.
    let sarif: serde_json::Value =
        serde_json::from_str(&stdout(&lint(&["--format", "sarif"]))).unwrap();
    let hit = sarif["runs"][0]["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["ruleId"] == "unparsable_sql")
        .expect("sarif lists the finding");
    let loc = &hit["locations"][0]["physicalLocation"];
    assert_eq!(loc["artifactLocation"]["uri"], "models/m_broken.sql");
    assert_eq!(loc["region"]["startLine"], 1);
    assert!(
        loc["region"].get("startColumn").is_none(),
        "file-scope only: {loc}"
    );
}

#[test]
fn unparsable_sql_stays_off_under_standard_and_fires_under_strict() {
    // The rule ships opt-in: `standard` (the default) reports the broken
    // model only in the tally, `strict` upgrades it to a finding.
    let tmp = tempfile::tempdir().unwrap();
    let root = unparsable_project(tmp.path());
    let lint = |extra: &[&str]| {
        let mut args: Vec<&str> = vec!["lint", "--source", root.to_str().unwrap()];
        args.extend_from_slice(extra);
        run(&args)
    };
    let out = lint(&["--format", "text", "--color", "never"]);
    let text = stdout(&out);
    assert!(
        !text.contains("unparsable_sql"),
        "standard reports no finding: {text}"
    );
    assert!(
        text.contains("1 model skipped SQL rules (unparsable SQL)"),
        "the tally still reports the skip: {text}"
    );
    let out = lint(&["--preset", "strict", "--format", "text", "--color", "never"]);
    let text = stdout(&out);
    assert!(
        text.contains("warning[unparsable_sql]: m_broken was skipped by SQL rules"),
        "strict upgrades the skip to a finding: {text}"
    );
}

#[test]
fn a_macro_generating_the_query_reports_jinja_generated() {
    // A whole-model `{{ }}` macro — the model's SQL body is generated,
    // not broken — reports the JinjaGenerated reason (never a parse
    // error), and the finding's help advises compiling, not editing.
    let tmp = tempfile::tempdir().unwrap();
    let root = common::write_project(
        tmp.path(),
        &[
            (
                "dbt_project.yml",
                "name: v\nversion: \"1.0.0\"\nconfig-version: 2\n",
            ),
            ("models/ok.sql", "select 1 as id\n"),
            ("models/m_macro.sql", "{{ some_pkg.union_all('a', 'b') }}\n"),
        ],
    );
    let lint = |extra: &[&str]| {
        let mut args: Vec<&str> = vec![
            "lint",
            "--source",
            root.to_str().unwrap(),
            "--rules",
            "unparsable_sql",
        ];
        args.extend_from_slice(extra);
        run(&args)
    };
    let text = stdout(&lint(&["--format", "text", "--color", "never"]));
    assert!(
        text.contains(
            "warning[unparsable_sql]: m_macro was skipped by SQL rules: \
             Jinja generates the query ({{…}} at 1:2)"
        ),
        "the generated-body reason names the tag, not a parse error: {text}"
    );
    assert!(
        text.contains("= help: a macro generates this SQL"),
        "the reason's own help advises compiling: {text}"
    );
    assert!(
        text.contains(
            "1 model skipped SQL rules (unparsable SQL): \
             m_macro (Jinja generates the query ({{…}} at 1:2))"
        ),
        "the tally prints the same reason: {text}"
    );
}

#[test]
fn enabled_unverifiable_models_leave_the_unparsed_summary() {
    // A model whose `enabled` expression source mode can't evaluate
    // keeps nothing: its `unparsable_sql` finding drops like every
    // unprovable finding, and `summary.unparsed_models` (count, names,
    // reasons) plus the text line drop it the same way.
    let tmp = tempfile::tempdir().unwrap();
    let root = common::write_project(
        tmp.path(),
        &[
            (
                "dbt_project.yml",
                "name: v\nversion: \"1.0.0\"\nconfig-version: 2\n",
            ),
            ("models/m_broken.sql", "select from where or\n"),
            (
                "models/m_uncertain.sql",
                "{{ config(enabled=var('missing')) }}\nselect from where or\n",
            ),
        ],
    );
    let lint = |extra: &[&str]| {
        let mut args: Vec<&str> = vec![
            "lint",
            "--source",
            root.to_str().unwrap(),
            "--rules",
            "unparsable_sql",
        ];
        args.extend_from_slice(extra);
        run(&args)
    };
    let json: serde_json::Value =
        serde_json::from_str(&stdout(&lint(&["--format", "json"]))).unwrap();
    assert_eq!(json["summary"]["unparsed_models"]["count"], 1);
    assert_eq!(
        json["summary"]["unparsed_models"]["names"],
        serde_json::json!(["m_broken"]),
        "the unverifiable model leaves the summary: {}",
        json["summary"]
    );
    assert_eq!(
        json["summary"]["unparsed_models"]["reasons"],
        serde_json::json!({"m_broken": "parse error at 1:13: Expected: table name, found: where"}),
        "…reasons included: {}",
        json["summary"]
    );
    let findings: Vec<&serde_json::Value> = json["gates"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|g| g["findings"].as_array().into_iter().flatten())
        .filter(|f| f["rule"] == "unparsable_sql")
        .collect();
    assert_eq!(
        findings.len(),
        1,
        "only the verifiable skip becomes a finding: {json}"
    );
    let text = stdout(&lint(&["--format", "text", "--color", "never"]));
    assert!(
        text.contains(
            "1 model skipped SQL rules (unparsable SQL): \
             m_broken (parse error at 1:13: Expected: table name, found: where)"
        ),
        "the text line names only the verifiable model: {text}"
    );
}

#[test]
fn unparsable_sql_suppresses_through_meta_and_exclude() {
    // `meta.dbtl.ignore` on the node and a config `exclude:` both drop
    // the finding — the tally still records the skip, since the model
    // WAS skipped.
    let tmp = tempfile::tempdir().unwrap();
    let root = unparsable_project(tmp.path());
    common::write_project(
        &root,
        &[(
            "models/schema.yml",
            "version: 2\n\nmodels:\n  - name: m_broken\n    meta:\n      dbtl:\n        ignore: [unparsable_sql]\n",
        )],
    );
    let lint = |extra: &[&str]| {
        let mut args: Vec<&str> = vec![
            "lint",
            "--source",
            root.to_str().unwrap(),
            "--rules",
            "unparsable_sql",
        ];
        args.extend_from_slice(extra);
        run(&args)
    };
    let out = lint(&["--format", "text", "--color", "never"]);
    let text = stdout(&out);
    assert!(
        !text.contains("unparsable_sql]: m_broken"),
        "meta.dbtl.ignore drops the finding: {text}"
    );
    assert!(
        text.contains("1 model skipped SQL rules (unparsable SQL)"),
        "the tally still records the skip: {text}"
    );
    std::fs::remove_file(root.join("models/schema.yml")).unwrap();
    std::fs::write(
        root.join(".dbtl.yml"),
        "lint:\n  rules:\n    unparsable_sql:\n      exclude: [m_broken]\n",
    )
    .unwrap();
    let out = lint(&["--format", "text", "--color", "never"]);
    let text = stdout(&out);
    assert!(
        !text.contains("unparsable_sql]: m_broken"),
        "exclude: drops the finding: {text}"
    );
    assert!(
        text.contains("1 model skipped SQL rules (unparsable SQL)"),
        "the tally still records the skip: {text}"
    );
}

#[test]
fn dbtl_yml_exclude_legacy_path_form_warns_once() {
    // A resource-relative `path:` in `.dbtl.yml` still suppresses (the
    // compat path keeps working) but reports the deprecation on stderr —
    // one line even when several marts findings were suppressed by it.
    let tmp = tempfile::tempdir().unwrap();
    let m = manifest_in(tmp.path());
    std::fs::copy(sample_manifest_path(), &m).unwrap();
    std::fs::write(
        tmp.path().join(".dbtl.yml"),
        "lint:\n  rules:\n    naming_conventions:\n      exclude: [\"path:marts\"]\n",
    )
    .unwrap();
    let out = lint_on(&m, &["--rules", "naming_conventions"]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let err = stderr(&out);
    let warnings: Vec<&str> = err.lines().filter(|l| l.starts_with("warning: ")).collect();
    assert_eq!(
        warnings,
        ["warning: selector 'path:marts' uses the deprecated \
         resource-relative path form — write it project-relative \
         instead: 'path:models/marts'"],
        "stderr: {err}"
    );
}

// ---------------- dbtl lint --fix / --fix-dry-run ----------------

/// A two-model scratch project: `stg_base` feeds `m`, whose `dead` CTE is
/// unread and whose statement carries a trailing `;` — one fixable finding
/// of each rule. `stg` keeps the naming so `unused_models` can orphan it.
fn fix_project(dir: &Path) -> PathBuf {
    common::write_project(
        dir,
        &[
            (
                "dbt_project.yml",
                "name: v\nversion: \"1.0.0\"\nconfig-version: 2\n",
            ),
            ("models/stg_base.sql", "select 1 as id\n"),
            // `m`'s parent edge rides the main select, not the dead CTE —
            // deleting `dead` can then introduce no orphan/root finding.
            (
                "models/m.sql",
                "with dead as (\n    select 1 as y\n)\nselect 2 as x from {{ ref('stg_base') }};\n",
            ),
        ],
    )
}

/// `lint --source <root>` with the caller's extras.
fn lint_src(root: &Path, extra: &[&str]) -> std::process::Output {
    let mut args: Vec<&str> = vec!["lint", "--source", root.to_str().unwrap()];
    args.extend_from_slice(extra);
    run(&args)
}

#[test]
fn lint_fix_rewrites_and_repeats_to_fixpoint() {
    let tmp = tempfile::tempdir().unwrap();
    let root = fix_project(tmp.path());
    let m = root.join("models/m.sql");

    // Both findings fixed → post-fix lint reports nothing → pass.
    let out = lint_src(
        &root,
        &["--rules", "trailing_semicolon,unused_cte", "--fix"],
    );
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.contains("2 findings auto-fixed in 1 file"),
        "the fixed tally line: {text}"
    );
    assert_eq!(
        std::fs::read_to_string(&m).unwrap(),
        "select 2 as x from {{ ref('stg_base') }}\n",
        "the CTE and the `;` both go"
    );

    // A second run has nothing left — idempotent, no fixed line.
    let out = lint_src(
        &root,
        &["--rules", "trailing_semicolon,unused_cte", "--fix"],
    );
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert!(
        !stdout(&out).contains("auto-fixed"),
        "nothing left to fix: {}",
        stdout(&out)
    );

    // Plain lint on the fixed file agrees — the write is real.
    let out = lint_src(&root, &["--rules", "trailing_semicolon,unused_cte"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
}

#[test]
fn lint_fix_cascade_deletes_newly_unread_ctes() {
    // `b` reads `a`; the main statement reads neither — deleting `b`
    // leaves `a` unread, which the SAME run's next round then removes.
    let tmp = tempfile::tempdir().unwrap();
    let root = common::write_project(
        tmp.path(),
        &[
            (
                "dbt_project.yml",
                "name: v\nversion: \"1.0.0\"\nconfig-version: 2\n",
            ),
            ("models/stg_base.sql", "select 1 as id\n"),
            // `m`'s parent edge rides the main select — the cascade can't
            // orphan `stg_base` or un-parent `m` itself.
            (
                "models/m.sql",
                "with a as (\n    select * from {{ ref('stg_base') }}\n),\nb as (\n    select * from a\n)\nselect 1 from {{ ref('stg_base') }}\n",
            ),
        ],
    );
    let out = lint_src(&root, &["--rules", "unused_cte", "--fix"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert_eq!(
        std::fs::read_to_string(root.join("models/m.sql")).unwrap(),
        "select 1 from {{ ref('stg_base') }}\n",
        "the with-clause goes entirely once `b`'s delete orphans `a`"
    );
}

#[test]
fn lint_fix_dry_run_prints_diff_and_writes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let root = fix_project(tmp.path());
    let m = root.join("models/m.sql");
    let before = std::fs::read_to_string(&m).unwrap();

    let out = lint_src(
        &root,
        &["--rules", "trailing_semicolon,unused_cte", "--fix-dry-run"],
    );
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.contains("--- a/models/m.sql") && text.contains("+++ b/models/m.sql"),
        "the unified-diff header: {text}"
    );
    assert!(text.contains("@@"), "a hunk body: {text}");
    assert!(
        text.contains("2 findings auto-fixable in 1 file (dry run"),
        "the dry-run tally: {text}"
    );
    assert_eq!(
        std::fs::read_to_string(&m).unwrap(),
        before,
        "dry run never writes"
    );
}

#[test]
fn lint_fix_dry_run_keeps_machine_stdout_clean() {
    let tmp = tempfile::tempdir().unwrap();
    let root = fix_project(tmp.path());
    let out = lint_src(
        &root,
        &[
            "--rules",
            "trailing_semicolon,unused_cte",
            "--fix-dry-run",
            "--format",
            "json",
        ],
    );
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let text = stdout(&out);
    serde_json::from_str::<serde_json::Value>(&text)
        .expect("json stdout stays parseable — the diff went to stderr");
    assert!(
        stderr(&out).contains("--- a/models/m.sql"),
        "the diff preview still prints, on stderr"
    );
}

#[test]
fn lint_fix_preserves_crlf_and_final_newline_style() {
    let tmp = tempfile::tempdir().unwrap();
    let root = common::write_project(
        tmp.path(),
        &[
            (
                "dbt_project.yml",
                "name: v\nversion: \"1.0.0\"\nconfig-version: 2\n",
            ),
            ("models/crlf.sql", "select 1 as x;\r\n"),
            ("models/nonl.sql", "select 2 as x;"),
        ],
    );
    let out = lint_src(&root, &["--rules", "trailing_semicolon", "--fix"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert_eq!(
        std::fs::read_to_string(root.join("models/crlf.sql")).unwrap(),
        "select 1 as x\r\n",
        "the CRLF survives the edit"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("models/nonl.sql")).unwrap(),
        "select 2 as x",
        "no newline materializes at EOF"
    );
}

#[test]
fn lint_fix_jinja_arm_semicolon_is_never_touched() {
    // The `;` lives only inside a `{% if %}` arm — deleting it would
    // change what one render branch says, so the rule finding can't
    // map to a literal source byte.
    let tmp = tempfile::tempdir().unwrap();
    let root = common::write_project(
        tmp.path(),
        &[
            (
                "dbt_project.yml",
                "name: v\nversion: \"1.0.0\"\nconfig-version: 2\n",
            ),
            (
                "models/m.sql",
                "{% if true %}\nselect 1;\n{% else %}\nselect 1;\n{% endif %}\n",
            ),
        ],
    );
    let before = std::fs::read_to_string(root.join("models/m.sql")).unwrap();
    let out = lint_src(&root, &["--rules", "trailing_semicolon", "--fix"]);
    let text = stdout(&out);
    assert!(!text.contains("auto-fixed"), "no fix applied: {text}");
    assert_eq!(
        std::fs::read_to_string(root.join("models/m.sql")).unwrap(),
        before,
        "the Jinja-arm `;` stays"
    );
}

#[test]
fn lint_fix_refuses_a_delete_that_orphans_a_model() {
    // `dead` is victim's ONLY reader — removing it would introduce an
    // `unused_models` finding on a different node, so the CTE delete is
    // reverted while the independent `;` fix still lands. `unused_models`
    // is deliberately NOT in `--rules`: the guard evaluates the full lint
    // set, so a narrowed run can't blind it.
    let tmp = tempfile::tempdir().unwrap();
    let root = common::write_project(
        tmp.path(),
        &[
            (
                "dbt_project.yml",
                "name: v\nversion: \"1.0.0\"\nconfig-version: 2\n",
            ),
            ("models/stg_victim.sql", "select 1 as id\n"),
            ("models/stg_base.sql", "select 1 as id\n"),
            (
                "models/m.sql",
                "with dead as (\n    select * from {{ ref('stg_victim') }}\n)\nselect 2 as x from {{ ref('stg_base') }};\n",
            ),
        ],
    );
    let out = lint_src(
        &root,
        &["--rules", "trailing_semicolon,unused_cte", "--fix"],
    );
    let err = stderr(&out);
    assert!(
        err.contains("would introduce a new unused_models finding"),
        "the guard warns under --rules narrowing: {err}"
    );
    let after = std::fs::read_to_string(root.join("models/m.sql")).unwrap();
    assert!(
        after.contains("dead as"),
        "the unsafe delete reverts: {after}"
    );
    assert!(!after.contains("x;"), "the safe `;` fix is kept: {after}");
}

#[test]
fn lint_fix_select_narrowing_still_guards_unselected_nodes() {
    // `--select m` narrows the report — but a fix on `m` that orphans the
    // unselected `victim` must still revert: the guard never narrows.
    let tmp = tempfile::tempdir().unwrap();
    let root = common::write_project(
        tmp.path(),
        &[
            (
                "dbt_project.yml",
                "name: v\nversion: \"1.0.0\"\nconfig-version: 2\n",
            ),
            ("models/stg_victim.sql", "select 1 as id\n"),
            ("models/stg_base.sql", "select 1 as id\n"),
            (
                "models/m.sql",
                "with dead as (\n    select * from {{ ref('stg_victim') }}\n)\nselect 2 as x from {{ ref('stg_base') }};\n",
            ),
        ],
    );
    let out = lint_src(
        &root,
        &[
            "--rules",
            "trailing_semicolon,unused_cte",
            "--select",
            "m",
            "--fix",
        ],
    );
    let err = stderr(&out);
    assert!(
        err.contains("would introduce a new unused_models finding"),
        "the guard sees past --select: {err}"
    );
    let after = std::fs::read_to_string(root.join("models/m.sql")).unwrap();
    assert!(
        after.contains("dead as"),
        "the orphaning delete reverts: {after}"
    );
    assert!(!after.contains("x;"), "the safe `;` fix is kept: {after}");
}

#[test]
fn lint_fix_refuses_traversal_original_file_path() {
    // A manifest-carried `original_file_path` with `..` must never let
    // the write escape the project root.
    let tmp = tempfile::tempdir().unwrap();
    let root = common::write_project(
        tmp.path(),
        &[(
            "dbt_project.yml",
            "name: v\nversion: \"1.0.0\"\nconfig-version: 2\n",
        )],
    );
    std::fs::create_dir_all(root.join("target")).unwrap();
    std::fs::write(
        root.join("target/manifest.json"),
        r#"{"metadata": {"project_name": "v"},
 "nodes": {
  "model.v.m": {
   "name": "m", "resource_type": "model", "package_name": "v",
   "path": "m.sql", "original_file_path": "../outside.sql",
   "raw_code": "select 1 as x;\n"
  }
 },
 "sources": {}, "parent_map": {}, "child_map": {}}"#,
    )
    .unwrap();
    let manifest = root.join("target/manifest.json");
    let out = run(&[
        "lint",
        "--manifest",
        manifest.to_str().unwrap(),
        "--rules",
        "trailing_semicolon",
        "--fix",
    ]);
    let err = stderr(&out);
    assert!(
        err.contains("not a project-relative path"),
        "the traversal refusal: {err}"
    );
    assert_eq!(out.status.code(), Some(1), "the finding stands: {err}");
    assert!(
        !root.parent().unwrap().join("outside.sql").exists(),
        "nothing was written outside the root"
    );
}

#[test]
fn lint_fix_json_summary_and_quiet() {
    let tmp = tempfile::tempdir().unwrap();
    let root = fix_project(tmp.path());
    // `--format json` carries `summary.fixed`.
    let out = lint_src(
        &root,
        &[
            "--rules",
            "trailing_semicolon,unused_cte",
            "--fix",
            "--format",
            "json",
        ],
    );
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let json: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    let fixed = &json["summary"]["fixed"];
    assert_eq!(fixed["findings"], 2, "summary.fixed.findings: {fixed}");
    assert_eq!(fixed["files"], 1, "summary.fixed.files: {fixed}");
    assert!(
        fixed["dry_run"].is_null() || fixed["dry_run"] == false,
        "summary.fixed.dry_run absent/false on a real fix: {fixed}"
    );

    // `--fix --quiet` still writes — quiet only silences report noise.
    std::fs::write(
        root.join("models/m.sql"),
        "with dead as (\n    select 1 as y\n)\nselect 2 as x from {{ ref('stg_base') }};\n",
    )
    .unwrap();
    let out = lint_src(
        &root,
        &[
            "--rules",
            "trailing_semicolon,unused_cte",
            "--fix",
            "--quiet",
        ],
    );
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert_eq!(
        std::fs::read_to_string(root.join("models/m.sql")).unwrap(),
        "select 2 as x from {{ ref('stg_base') }}\n",
        "--quiet silences output, not the write"
    );
}

#[test]
fn lint_fix_stale_manifest_is_warned_not_patched() {
    // Manifest under <project>/target/ — the root resolves, but the
    // file on disk drifted from `raw_code` → never patched.
    let tmp = tempfile::tempdir().unwrap();
    let root = common::write_project(
        tmp.path(),
        &[
            (
                "dbt_project.yml",
                "name: v\nversion: \"1.0.0\"\nconfig-version: 2\n",
            ),
            ("models/m.sql", "select 999 as x;\n"),
        ],
    );
    std::fs::create_dir_all(root.join("target")).unwrap();
    std::fs::write(
        root.join("target/manifest.json"),
        r#"{"metadata": {"project_name": "v"},
 "nodes": {
  "model.v.m": {
   "name": "m", "resource_type": "model", "package_name": "v",
   "path": "m.sql", "original_file_path": "models/m.sql",
   "raw_code": "select 1 as x;\n"
  }
 },
 "sources": {}, "parent_map": {}, "child_map": {}}"#,
    )
    .unwrap();
    let manifest = root.join("target/manifest.json");
    let out = run(&[
        "lint",
        "--manifest",
        manifest.to_str().unwrap(),
        "--rules",
        "trailing_semicolon",
        "--fix",
    ]);
    // The finding stands (file skipped) → the error still gates.
    assert_eq!(out.status.code(), Some(1), "stderr: {}", stderr(&out));
    assert!(
        stderr(&out).contains("differs from the manifest's raw_code"),
        "the drift warning: {}",
        stderr(&out)
    );
    // …and the report lists the refused edit — file, rule, reason.
    assert!(
        stdout(&out).contains(
            "models/m.sql: trailing_semicolon — file on disk differs from the manifest's raw_code"
        ),
        "the drift refusal row: {}",
        stdout(&out)
    );
    assert_eq!(
        std::fs::read_to_string(root.join("models/m.sql")).unwrap(),
        "select 999 as x;\n",
        "a drifted file is never written"
    );
}

#[test]
fn lint_fix_refused_edits_are_listed_with_file_rule_reason() {
    // Two refusals, two causes: a `;` inside Jinja the planner won't
    // cut, and an `unused_cte` delete that would orphan `m`'s only
    // parent edge — the list must name file, rule, and reason for each.
    let tmp = tempfile::tempdir().unwrap();
    let root = common::write_project(
        tmp.path(),
        &[
            (
                "dbt_project.yml",
                "name: v\nversion: \"1.0.0\"\nconfig-version: 2\n",
            ),
            ("models/base.sql", "select 1 as id\n"),
            (
                "models/m.sql",
                "with dead as (select * from {{ ref('base') }})\nselect 2\n",
            ),
            ("models/j.sql", "select 1\n{% if x %};{% endif %}\n"),
        ],
    );
    let out = lint_src(
        &root,
        &[
            "--rules",
            "trailing_semicolon,unused_cte,unused_models",
            "--fix",
        ],
    );
    let text = stdout(&out);
    assert!(
        text.contains("2 fix edits refused:"),
        "the refusal header: {text}"
    );
    assert!(
        text.contains(
            "models/j.sql: trailing_semicolon — the `;` sits inside a Jinja tag or block"
        ),
        "the planner refusal row: {text}"
    );
    assert!(
        text.contains("models/m.sql: unused_cte — the edit would introduce a new"),
        "the introduced-finding refusal row: {text}"
    );
    // A refused edit leaves its file untouched and its finding standing.
    assert_eq!(
        std::fs::read_to_string(root.join("models/j.sql")).unwrap(),
        "select 1\n{% if x %};{% endif %}\n"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("models/m.sql")).unwrap(),
        "with dead as (select * from {{ ref('base') }})\nselect 2\n"
    );
    // A run with no fix flags never prints the list.
    let out = lint_src(&root, &["--rules", "trailing_semicolon"]);
    assert!(
        !stdout(&out).contains("refused"),
        "no refusal list without --fix: {}",
        stdout(&out)
    );
}

#[test]
fn lint_fix_dry_run_lists_refusals_in_text_and_json() {
    // The refusal rows are report data, not stderr-only warnings: the
    // dry-run text run lists them and `--format json` carries them on
    // `summary.fix_refused`.
    let tmp = tempfile::tempdir().unwrap();
    let root = common::write_project(
        tmp.path(),
        &[
            (
                "dbt_project.yml",
                "name: v\nversion: \"1.0.0\"\nconfig-version: 2\n",
            ),
            ("models/j.sql", "select 1\n{% if x %};{% endif %}\n"),
        ],
    );
    let out = lint_src(&root, &["--rules", "trailing_semicolon", "--fix-dry-run"]);
    let text = stdout(&out);
    assert!(
        text.contains("1 fix edit refused:"),
        "the dry-run refusal header: {text}"
    );
    assert!(
        text.contains("models/j.sql: trailing_semicolon"),
        "the dry-run refusal row: {text}"
    );
    let out = lint_src(
        &root,
        &[
            "--rules",
            "trailing_semicolon",
            "--fix-dry-run",
            "--format",
            "json",
        ],
    );
    let json: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    let refused = json["summary"]["fix_refused"].as_array().unwrap();
    assert_eq!(refused.len(), 1, "summary.fix_refused: {refused:?}");
    assert_eq!(refused[0]["file"], "models/j.sql");
    assert_eq!(refused[0]["rule"], "trailing_semicolon");
    assert_eq!(
        refused[0]["reason"],
        "the `;` sits inside a Jinja tag or block"
    );
    // And a no-fix JSON run omits the field entirely.
    let out = lint_src(
        &root,
        &["--rules", "trailing_semicolon", "--format", "json"],
    );
    let json: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert!(
        json["summary"]["fix_refused"].is_null(),
        "no fix_refused key without --fix: {}",
        json["summary"]
    );
}

#[test]
fn lint_fix_manifest_under_target_writes_the_file() {
    // A manifest at <project>/target/manifest.json anchors the root —
    // `original_file_path` resolves against it and `raw_code` matches
    // the file → the fix applies like source mode.
    let tmp = tempfile::tempdir().unwrap();
    let root = common::write_project(
        tmp.path(),
        &[
            (
                "dbt_project.yml",
                "name: v\nversion: \"1.0.0\"\nconfig-version: 2\n",
            ),
            ("models/m.sql", "select 1 as x;\n"),
        ],
    );
    std::fs::create_dir_all(root.join("target")).unwrap();
    std::fs::write(
        root.join("target/manifest.json"),
        r#"{"metadata": {"project_name": "v"},
 "nodes": {
  "model.v.m": {
   "name": "m", "resource_type": "model", "package_name": "v",
   "path": "m.sql", "original_file_path": "models/m.sql",
   "raw_code": "select 1 as x;\n"
  }
 },
 "sources": {}, "parent_map": {}, "child_map": {}}"#,
    )
    .unwrap();
    let manifest = root.join("target/manifest.json");
    let out = run(&[
        "lint",
        "--manifest",
        manifest.to_str().unwrap(),
        "--rules",
        "trailing_semicolon",
        "--fix",
    ]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert_eq!(
        std::fs::read_to_string(root.join("models/m.sql")).unwrap(),
        "select 1 as x\n",
        "manifest-mode fixing writes the resolved file"
    );
}

/// `models/m.sql` = `select 1 as x;` plus a `target/manifest.json` whose
/// `raw_code` matches it — the manifest-mode `--fix` setup. Returns the
/// project root.
fn fix_manifest_project(dir: &Path) -> PathBuf {
    let root = common::write_project(
        dir,
        &[
            (
                "dbt_project.yml",
                "name: v\nversion: \"1.0.0\"\nconfig-version: 2\n",
            ),
            ("models/m.sql", "select 1 as x;\n"),
        ],
    );
    write_fix_manifest(&root, "models/m.sql");
    root
}

/// `<root>/target/manifest.json` with one model at `ofp` whose `raw_code`
/// is `select 1 as x;`.
fn write_fix_manifest(root: &Path, ofp: &str) {
    std::fs::create_dir_all(root.join("target")).unwrap();
    std::fs::write(
        root.join("target/manifest.json"),
        r#"{"metadata": {"project_name": "v"},
 "nodes": {
  "model.v.m": {
   "name": "m", "resource_type": "model", "package_name": "v",
   "path": "m.sql", "original_file_path": "OFP",
   "raw_code": "select 1 as x;\n"
  }
 },
 "sources": {}, "parent_map": {}, "child_map": {}}"#
            .replace("OFP", ofp),
    )
    .unwrap();
}

/// `lint --manifest <root>/target/manifest.json --rules trailing_semicolon --fix`.
fn fix_manifest_run(root: &Path) -> std::process::Output {
    let manifest = root.join("target/manifest.json");
    run(&[
        "lint",
        "--manifest",
        manifest.to_str().unwrap(),
        "--rules",
        "trailing_semicolon",
        "--fix",
    ])
}

/// The `.dbtl-tmp` files left in `dir` — a finished `--fix` leaves none
/// of its own.
fn temp_files(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .filter(|n| n.ends_with(".dbtl-tmp"))
        .collect();
    names.sort();
    names
}

#[test]
fn lint_fix_never_clobbers_a_file_at_the_old_temp_name() {
    // Earlier releases wrote through the fixed name `.<file>.dbtl-tmp`;
    // a file already sitting there must survive the fix untouched.
    let tmp = tempfile::tempdir().unwrap();
    let root = fix_manifest_project(tmp.path());
    let planted = root.join("models/.m.sql.dbtl-tmp");
    std::fs::write(&planted, "planted\n").unwrap();

    let out = fix_manifest_run(&root);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert_eq!(
        std::fs::read_to_string(root.join("models/m.sql")).unwrap(),
        "select 1 as x\n",
        "the fix still applies"
    );
    assert_eq!(std::fs::read_to_string(&planted).unwrap(), "planted\n");
    assert_eq!(
        temp_files(&root.join("models")),
        vec![".m.sql.dbtl-tmp".to_string()],
        "no temp file of the run is left behind"
    );
}

#[cfg(unix)]
#[test]
fn lint_fix_never_follows_a_symlink_at_the_old_temp_name() {
    // A link planted at the old fixed temp name must not redirect the
    // write to its destination.
    let tmp = tempfile::tempdir().unwrap();
    let root = fix_manifest_project(tmp.path());
    let victim = tmp.path().join("victim.txt");
    std::fs::write(&victim, "victim\n").unwrap();
    std::os::unix::fs::symlink(&victim, root.join("models/.m.sql.dbtl-tmp")).unwrap();

    let out = fix_manifest_run(&root);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert_eq!(
        std::fs::read_to_string(root.join("models/m.sql")).unwrap(),
        "select 1 as x\n"
    );
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "victim\n");
}

#[cfg(unix)]
#[test]
fn lint_fix_refuses_a_symlinked_model_file() {
    // `models/m.sql` is a link to a file elsewhere: writing through it
    // would edit a file outside the path the manifest names, and a
    // rename would replace the link with a regular file — neither
    // happens; the edit is refused like a drifted file, on `--fix` and
    // `--fix-dry-run` alike.
    let tmp = tempfile::tempdir().unwrap();
    let root = fix_manifest_project(tmp.path());
    let shared = tmp.path().join("shared.sql");
    let link = root.join("models/m.sql");
    std::fs::rename(&link, &shared).unwrap();
    std::os::unix::fs::symlink(&shared, &link).unwrap();

    // The dry run refuses the same edit and previews no diff for it.
    let manifest = root.join("target/manifest.json");
    let out = run(&[
        "lint",
        "--manifest",
        manifest.to_str().unwrap(),
        "--rules",
        "trailing_semicolon",
        "--fix-dry-run",
    ]);
    assert!(
        stdout(&out).contains("models/m.sql: trailing_semicolon — file is a symbolic link"),
        "the dry-run refusal row: {}",
        stdout(&out)
    );
    assert!(
        !stdout(&out).contains("+++ b/models/m.sql"),
        "no diff for a refused file: {}",
        stdout(&out)
    );

    let out = fix_manifest_run(&root);
    // The finding stands (file skipped) → the error still gates.
    assert_eq!(out.status.code(), Some(1), "stderr: {}", stderr(&out));
    assert!(
        stderr(&out).contains("--fix: models/m.sql: file is a symbolic link"),
        "the symlink warning: {}",
        stderr(&out)
    );
    assert!(
        stdout(&out).contains("models/m.sql: trailing_semicolon — file is a symbolic link"),
        "the symlink refusal row: {}",
        stdout(&out)
    );
    assert!(
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink(),
        "the link stays a link"
    );
    assert_eq!(
        std::fs::read_to_string(&shared).unwrap(),
        "select 1 as x;\n",
        "the link's destination is never written"
    );
    assert!(temp_files(&root.join("models")).is_empty());
}

/// A project whose `models/shared` is a link to `target_dir`, with
/// `target_dir/m.sql` = `select 1 as x;` and a manifest naming
/// `models/shared/m.sql`. Returns the project root.
#[cfg(unix)]
fn fix_project_with_linked_dir(dir: &Path, target_dir: &Path) -> PathBuf {
    let root = common::write_project(
        dir,
        &[(
            "dbt_project.yml",
            "name: v\nversion: \"1.0.0\"\nconfig-version: 2\n",
        )],
    );
    std::fs::create_dir_all(root.join("models")).unwrap();
    std::fs::create_dir_all(target_dir).unwrap();
    std::fs::write(target_dir.join("m.sql"), "select 1 as x;\n").unwrap();
    std::os::unix::fs::symlink(target_dir, root.join("models/shared")).unwrap();
    write_fix_manifest(&root, "models/shared/m.sql");
    root
}

#[cfg(unix)]
#[test]
fn lint_fix_refuses_a_model_under_a_linked_dir_outside_the_project() {
    // `models/shared` links to a directory outside the project: the path
    // is lexically clean and the file itself is regular, but the temp
    // file and the rename would land outside — refused on `--fix` and
    // `--fix-dry-run` alike.
    let tmp = tempfile::tempdir().unwrap();
    let outside = tmp.path().join("outside");
    let root = fix_project_with_linked_dir(&tmp.path().join("p"), &outside);
    let refusal = "models/shared/m.sql: trailing_semicolon — file resolves outside the project";

    let manifest = root.join("target/manifest.json");
    let out = run(&[
        "lint",
        "--manifest",
        manifest.to_str().unwrap(),
        "--rules",
        "trailing_semicolon",
        "--fix-dry-run",
    ]);
    assert!(
        stdout(&out).contains(refusal),
        "the dry-run refusal row: {}",
        stdout(&out)
    );

    let out = fix_manifest_run(&root);
    assert_eq!(out.status.code(), Some(1), "stderr: {}", stderr(&out));
    assert!(
        stderr(&out).contains("--fix: models/shared/m.sql: file resolves outside the project"),
        "the warning: {}",
        stderr(&out)
    );
    assert!(
        stdout(&out).contains(refusal),
        "the refusal row: {}",
        stdout(&out)
    );
    assert_eq!(
        std::fs::read_to_string(outside.join("m.sql")).unwrap(),
        "select 1 as x;\n",
        "the file outside is never written"
    );
    assert!(temp_files(&outside).is_empty(), "no temp file outside");
}

#[cfg(unix)]
#[test]
fn lint_fix_writes_through_a_linked_dir_inside_the_project() {
    // Projects link shared folders; a link that stays inside the project
    // keeps working, and stays a link.
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("p");
    let shared = project.join("shared_models");
    let root = fix_project_with_linked_dir(&project, &shared);

    let out = fix_manifest_run(&root);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert_eq!(
        std::fs::read_to_string(shared.join("m.sql")).unwrap(),
        "select 1 as x\n"
    );
    assert!(
        std::fs::symlink_metadata(root.join("models/shared"))
            .unwrap()
            .file_type()
            .is_symlink(),
        "the link stays a link"
    );
    assert!(temp_files(&shared).is_empty());
}

#[cfg(unix)]
#[test]
fn lint_fix_keeps_the_file_mode() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let root = fix_manifest_project(tmp.path());
    let m = root.join("models/m.sql");
    std::fs::set_permissions(&m, std::fs::Permissions::from_mode(0o640)).unwrap();

    let out = fix_manifest_run(&root);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert_eq!(std::fs::read_to_string(&m).unwrap(), "select 1 as x\n");
    assert_eq!(
        std::fs::metadata(&m).unwrap().permissions().mode() & 0o777,
        0o640,
        "the replacement carries the original mode"
    );
}

#[test]
fn lint_fix_manifest_outside_target_is_a_usage_error() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manifest_in(tmp.path());
    let out = run(&["lint", "--manifest", m.to_str().unwrap(), "--fix"]);
    assert_eq!(out.status.code(), Some(2), "stderr: {}", stderr(&out));
    assert!(
        stderr(&out).contains("project root"),
        "the usage message explains: {}",
        stderr(&out)
    );
}

#[test]
fn lint_fix_rules_and_select_narrow_the_fixes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = fix_project(tmp.path());
    // `--rules trailing_semicolon` — the CTE finding isn't even
    // evaluated, so only the `;` goes.
    let out = lint_src(&root, &["--rules", "trailing_semicolon", "--fix"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let after = std::fs::read_to_string(root.join("models/m.sql")).unwrap();
    assert!(after.contains("dead as"), "the CTE stays: {after}");
    assert!(!after.contains("x;"), "the `;` fix lands: {after}");

    // Revert, then `--select` the other model — `m` is untouched.
    std::fs::write(
        root.join("models/m.sql"),
        "with dead as (\n    select 1 as y\n)\nselect 2 as x from {{ ref('stg_base') }};\n",
    )
    .unwrap();
    let out = lint_src(
        &root,
        &[
            "--rules",
            "trailing_semicolon,unused_cte",
            "--select",
            "stg_base",
            "--fix",
        ],
    );
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let after = std::fs::read_to_string(root.join("models/m.sql")).unwrap();
    assert!(
        after.contains("select 2 as x from {{ ref('stg_base') }};"),
        "m is out of the selection — untouched: {after}"
    );
}

#[test]
fn lint_fix_flag_conflicts_are_usage_errors() {
    let tmp = tempfile::tempdir().unwrap();
    let root = fix_project(tmp.path());
    for extra in [
        vec!["--fix", "--fix-dry-run"],
        vec!["--fix", "--write-baseline"],
        vec!["--fix-dry-run", "--write-baseline"],
        vec!["--fix", "--list-rules"],
        vec!["--fix", "--explain", "unused_cte"],
        vec!["--fix-dry-run", "--quiet"],
    ] {
        let out = lint_src(&root, &extra);
        assert_eq!(
            out.status.code(),
            Some(2),
            "{extra:?} conflicts — stderr: {}",
            stderr(&out)
        );
    }
}

// ---- withheld findings summary ----------------------------------------------
//
// A replaced `{{ }}` that could add the condition an absence-finding
// candidate lacks withholds the candidate — the model parses, no
// finding reports, and the summary names the (model, rule) pair. The
// pairs are informational: they never gate and they follow `--rules`,
// `--select`, and suppression exactly like the findings they stood in
// for.

/// A scratch project whose `{{ }}` tags withhold: `joined`'s comma-join
/// candidate sits next to an unresolvable clause tag and `ctes`'s
/// unread CTE next to an opaque call — `tagged_clean`'s tag withholds
/// nothing (no candidates) and `clean` carries no tag at all.
fn withheld_project(dir: &Path) -> PathBuf {
    common::write_project(
        dir,
        &[
            (
                "dbt_project.yml",
                "name: v\nversion: \"1.0.0\"\nconfig-version: 2\n",
            ),
            ("models/a.sql", "select 1 as id\n"),
            ("models/b.sql", "select 1 as id\n"),
            (
                "models/joined.sql",
                "select a.id from \"a\" a, \"b\" b {{ m() }}\n",
            ),
            (
                "models/ctes.sql",
                "with u as (select * from a),\n     v as (select * from a)\nselect * from u {{ mystery() }}\n",
            ),
            (
                "models/tagged_clean.sql",
                "select a.id from \"a\" a {{ m() }}\n",
            ),
        ],
    )
}

#[test]
fn withheld_pairs_report_in_lint_text_and_json() {
    let tmp = tempfile::tempdir().unwrap();
    let root = withheld_project(tmp.path());
    let rules = ["--rules", "cartesian_join,unused_cte"];
    let out = lint_src(
        &root,
        &[&rules[..], &["--format", "text", "--color", "never"][..]].concat(),
    );
    let text = stdout(&out);
    assert!(
        text.contains(
            "2 models had SQL findings withheld next to {{…}} tags: \
             ctes (unused_cte), joined (cartesian_join)"
        ),
        "the withheld line names each model's muted rules: {text}"
    );
    assert!(
        text.contains("lint target/manifest.json (it carries compiled_code)"),
        "the help line follows: {text}"
    );
    assert!(
        !text.contains("tagged_clean"),
        "a tag without candidates is never named: {text}"
    );
    assert_eq!(out.status.code(), Some(0), "nothing gated: {text}");
    let out = lint_src(&root, &[&rules[..], &["--format", "json"][..]].concat());
    let json: serde_json::Value = serde_json::from_str(&stdout(&out)).expect("stdout is pure JSON");
    assert_eq!(json["summary"]["withheld"]["count"], 2);
    assert_eq!(
        json["summary"]["withheld"]["names"],
        serde_json::json!(["ctes", "joined"])
    );
    assert_eq!(
        json["summary"]["withheld"]["rules"],
        serde_json::json!({"ctes": ["unused_cte"], "joined": ["cartesian_join"]})
    );
    let out = lint_src(
        &root,
        &[&rules[..], &["--format", "concise", "--color", "never"][..]].concat(),
    );
    assert!(
        stdout(&out).contains(
            "2 models had SQL findings withheld next to {{…}} tags: \
             ctes (unused_cte), joined (cartesian_join)"
        ),
        "the concise summary carries the same line: {}",
        stdout(&out)
    );
}

#[test]
fn check_lint_reports_the_same_withheld_pairs() {
    let tmp = tempfile::tempdir().unwrap();
    let root = withheld_project(tmp.path());
    let r = root.to_str().unwrap();
    let out = run(&[
        "check",
        "--source",
        r,
        "--lint",
        "--rules",
        "cartesian_join,unused_cte",
        "--format",
        "json",
    ]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let json: serde_json::Value = serde_json::from_str(&stdout(&out)).expect("stdout is pure JSON");
    assert_eq!(
        json["summary"]["withheld"],
        serde_json::json!({
            "count": 2,
            "names": ["ctes", "joined"],
            "rules": {"ctes": ["unused_cte"], "joined": ["cartesian_join"]},
        }),
        "check --lint lifts the same summary the lint report does: {json}"
    );
    let out = run(&[
        "check",
        "--source",
        r,
        "--lint",
        "--rules",
        "cartesian_join,unused_cte",
        "--format",
        "text",
        "--color",
        "never",
    ]);
    assert!(
        stdout(&out).contains(
            "2 models had SQL findings withheld next to {{…}} tags: \
             ctes (unused_cte), joined (cartesian_join)"
        ),
        "the text render carries the same line: {}",
        stdout(&out)
    );
}

#[test]
fn withheld_pairs_follow_rules_select_and_suppression() {
    let tmp = tempfile::tempdir().unwrap();
    let root = withheld_project(tmp.path());
    // `--rules` narrows the tally to the rules that ran — `unused_cte`
    // alone leaves only `ctes`'s pair.
    let out = lint_src(&root, &["--rules", "unused_cte", "--format", "json"]);
    let json: serde_json::Value = serde_json::from_str(&stdout(&out)).expect("stdout is pure JSON");
    assert_eq!(
        json["summary"]["withheld"]["names"],
        serde_json::json!(["ctes"]),
        "the cartesian pair reports nothing when its rule never ran: {json}"
    );
    // `--select` narrows like `unparsed` — `joined` alone keeps its pair.
    let out = lint_src(
        &root,
        &[
            "--rules",
            "cartesian_join,unused_cte",
            "--select",
            "joined",
            "--format",
            "json",
        ],
    );
    let json: serde_json::Value = serde_json::from_str(&stdout(&out)).expect("stdout is pure JSON");
    assert_eq!(
        json["summary"]["withheld"]["names"],
        serde_json::json!(["joined"]),
        "the selection drops the unselected pairs: {json}"
    );
    // `meta.dbtl.ignore` on the node drops its pair like the finding it
    // stood in for.
    common::write_project(
        &root,
        &[(
            "models/schema.yml",
            "version: 2\n\nmodels:\n  - name: joined\n    meta:\n      dbtl:\n        ignore: [cartesian_join]\n",
        )],
    );
    let out = lint_src(
        &root,
        &["--rules", "cartesian_join,unused_cte", "--format", "json"],
    );
    let json: serde_json::Value = serde_json::from_str(&stdout(&out)).expect("stdout is pure JSON");
    assert_eq!(
        json["summary"]["withheld"]["names"],
        serde_json::json!(["ctes"]),
        "the suppressed model's pair reports nothing: {json}"
    );
}

#[test]
fn no_withheld_pairs_means_no_line_and_no_key() {
    // A tag-free project — no withheld line in text, no `withheld` key
    // in JSON, so the run reads exactly as it did before.
    let tmp = tempfile::tempdir().unwrap();
    let root = common::write_project(
        tmp.path(),
        &[
            (
                "dbt_project.yml",
                "name: v\nversion: \"1.0.0\"\nconfig-version: 2\n",
            ),
            ("models/a.sql", "select 1 as id\n"),
        ],
    );
    let out = lint_src(&root, &["--rules", "cartesian_join,unused_cte"]);
    assert!(
        !stdout(&out).contains("withheld"),
        "nothing withheld — no summary line: {}",
        stdout(&out)
    );
    let out = lint_src(&root, &["--rules", "cartesian_join", "--format", "json"]);
    let json: serde_json::Value = serde_json::from_str(&stdout(&out)).expect("stdout is pure JSON");
    assert!(
        json["summary"].get("withheld").is_none(),
        "an empty withheld set never serializes: {json}"
    );
}
