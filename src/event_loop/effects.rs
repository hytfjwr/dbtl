use super::*;
use std::path::Path;

/// Perform a side effect requested by the reducer. The only impure surface:
/// it suspends/reinits the terminal for `$EDITOR`, shells out to the clipboard,
/// or reloads the manifest. Effects that fail non-fatally (editor, clipboard,
/// reload, file write) keep the TUI running and surface the failure on the
/// notice channel — overwriting the reducer's optimistic intent toast, so the
/// toast never claims a copy/export that didn't happen.
pub(super) fn run_effect(
    terminal: &mut DefaultTerminal,
    app: &mut App,
    effect: Effect,
) -> Result<()> {
    match effect {
        Effect::OpenEditor(path) => open_in_editor(terminal, app, &path)?,
        Effect::Yank(text) => {
            if yank_to_clipboard(&text).is_err() {
                app.set_notice_level(
                    dbtl::NoticeLevel::Warning,
                    "Copy failed (clipboard unavailable)",
                );
            }
        }
        Effect::ReloadManifest => {
            // On failure the app is left unchanged (reload `?`-returns before
            // mutating), so we keep running on the old data. Load warnings and
            // failures are WARNING-level; a clean reload stays info.
            let (level, note) = match app.reload() {
                Ok(w) if w.is_empty() => (dbtl::NoticeLevel::Info, "Reloaded".to_string()),
                Ok(w) => (
                    dbtl::NoticeLevel::Warning,
                    format!("Reloaded — {}", warnings_tail(&w)),
                ),
                Err(_) => (
                    dbtl::NoticeLevel::Warning,
                    "Reload failed (kept previous data)".to_string(),
                ),
            };
            app.set_notice_level(level, note);
        }
        Effect::WriteFile { path, contents } => {
            match write_new_file(Path::new(""), &path, &contents) {
                // The reducer's optimistic toast named the requested file;
                // name the one actually written when an existing file pushed
                // the export to a numbered name.
                Ok(written) if written != path => app.set_notice(format!("Exported {written}")),
                Ok(_) => {}
                Err(e) => app.set_notice_level(
                    dbtl::NoticeLevel::Warning,
                    match e.left_behind {
                        Some(left) => {
                            format!("Export failed: {path} (partial file {left} left in place)")
                        }
                        None => format!("Export failed: {path}"),
                    },
                ),
            }
        }
        Effect::DbtParse => run_dbt_parse(terminal, app)?,
    }
    Ok(())
}

/// How many numbered names [`write_new_file`] tries before giving up.
const MAX_EXPORT_SUFFIX: u32 = 999;

/// A failed export. `left_behind` names a partial file that stayed on
/// disk because the platform can't confirm it is still the one the
/// export created (see [`remove_partial`]) — the toast reports it.
#[derive(Debug, PartialEq)]
pub(super) struct ExportError {
    pub left_behind: Option<String>,
}

/// Write `contents` to a NEW file `dir/name`, never replacing an existing
/// one: when `name` is taken, `<stem>-1.<ext>`, `<stem>-2.<ext>`, … are
/// tried in turn. Each attempt opens with `create_new`, so a file (or
/// symlink) appearing between the check and the write is never clobbered
/// or followed. Returns the file name written (relative to `dir`). A
/// failed write removes the half-written file while the name still
/// refers to it.
pub(super) fn write_new_file(
    dir: &Path,
    name: &str,
    contents: &str,
) -> Result<String, ExportError> {
    write_new_file_with(dir, name, |file, _| file.write_all(contents.as_bytes()))
}

/// [`write_new_file`] with the write itself passed in — the tests fail
/// it, or swap the file out from under it, to reach the cleanup.
pub(super) fn write_new_file_with(
    dir: &Path,
    name: &str,
    mut write: impl FnMut(&mut std::fs::File, &Path) -> std::io::Result<()>,
) -> Result<String, ExportError> {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, Some(ext)),
        _ => (name, None),
    };
    let failed = ExportError { left_behind: None };
    for n in 0..=MAX_EXPORT_SUFFIX {
        let candidate = match (n, ext) {
            (0, _) => name.to_string(),
            (n, Some(ext)) => format!("{stem}-{n}.{ext}"),
            (n, None) => format!("{stem}-{n}"),
        };
        let path = dir.join(&candidate);
        let mut file = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err(failed),
        };
        if write(&mut file, &path).is_err() {
            let left = remove_partial(&file, &path);
            return Err(ExportError {
                left_behind: left.then_some(candidate),
            });
        }
        return Ok(candidate);
    }
    // Every numbered name is taken.
    Err(failed)
}

/// Remove the partial export at `path` — only while `path` still names
/// `file`, the one this export created: another process may have
/// replaced the entry during the write, and its file must survive. Unix
/// compares device + inode of the open handle with the path's (not
/// followed); a swap landing between that comparison and the unlink
/// still loses, as POSIX has no unlink-if-same-file. Returns whether a
/// partial file was left in place.
#[cfg(unix)]
fn remove_partial(file: &std::fs::File, path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let ours = match (file.metadata(), std::fs::symlink_metadata(path)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        _ => false,
    };
    if ours {
        return std::fs::remove_file(path).is_err();
    }
    // The name now holds someone else's file (or nothing); ours is no
    // longer reachable by it.
    false
}

/// Windows: std has no stable way to read a file's identity (the file
/// index is unstable), so ownership can't be confirmed — the partial file
/// stays and the toast names it, rather than risk deleting a replacement.
#[cfg(not(unix))]
fn remove_partial(_: &std::fs::File, _: &Path) -> bool {
    true
}

/// Run `dbt parse` in the project root and adopt the regenerated
/// `target/manifest.json` as the data source. Every failure (no dbt on PATH, no
/// project file, non-zero exit, missing/corrupt manifest) keeps the TUI running
/// on the current data and reports via the notice toast.
///
/// The TUI is suspended around the subprocess (same dance as `$EDITOR`) so
/// dbt's own progress/error output is visible while it runs.
pub(super) fn run_dbt_parse(terminal: &mut DefaultTerminal, app: &mut App) -> Result<()> {
    let Some(dbt) = find_dbt() else {
        app.set_notice_level(dbtl::NoticeLevel::Warning, "dbt not found in PATH");
        return Ok(());
    };
    let root = app.project_root().to_path_buf();
    if !root.join("dbt_project.yml").is_file() {
        app.set_notice_level(
            dbtl::NoticeLevel::Warning,
            format!("No dbt_project.yml in {}", root.display()),
        );
        return Ok(());
    }

    // Leave the TUI exactly like the editor suspend; always re-init even if
    // the subprocess failed, or the terminal stays corrupted.
    set_keyboard_enhancement(false);
    set_mouse_capture(false);
    ratatui::restore();
    // `--vars` rides verbatim — dbt parses the same text `--vars` the launch
    // took, so the generated manifest's `enabled`/rendered values match the
    // source-mode graph the app is replacing.
    let mut cmd = dbt_command(&dbt);
    cmd.arg("parse");
    let vars = app.cli_vars().map(|v| v.raw().to_string());
    if let Some(v) = &vars {
        cmd.arg("--vars").arg(v);
    }
    println!(
        "dbtl: running `dbt parse{}` in {} ...",
        vars.as_deref()
            .map(|v| format!(" --vars '{v}'"))
            .unwrap_or_default(),
        root.display()
    );
    let status = cmd.current_dir(&root).status();
    *terminal = ratatui::try_init().context("failed to re-init terminal after dbt parse")?;
    set_keyboard_enhancement(true);
    set_mouse_capture(true);
    let _ = terminal.clear();

    match status {
        Ok(s) if s.success() => {}
        Ok(_) => {
            app.set_notice_level(
                dbtl::NoticeLevel::Warning,
                "dbt parse failed (kept current data)",
            );
            return Ok(());
        }
        Err(_) => {
            app.set_notice_level(
                dbtl::NoticeLevel::Warning,
                "Failed to launch dbt (kept current data)",
            );
            return Ok(());
        }
    }
    // `<root>/target/manifest.json` — `default_target_dir` names the `target`
    // half so every auto-detect spells it the same way.
    let manifest = match dbtl::default_target_dir(None, Some(&root))
        .map(|target| target.join("manifest.json"))
    {
        Some(m) if m.is_file() => m,
        _ => {
            app.set_notice_level(
                dbtl::NoticeLevel::Warning,
                "dbt parse wrote no target/manifest.json",
            );
            return Ok(());
        }
    };
    // On a load error `adopt_manifest` restores the previous source, so the
    // app keeps running on the pre-parse data. Load warnings (unhandled
    // resource_types, scope warnings) ride the toast like a manual reload.
    let (level, note) = match app.adopt_manifest(manifest) {
        Ok(w) if w.is_empty() => (
            dbtl::NoticeLevel::Info,
            "dbt parse OK: now reading target/manifest.json".to_string(),
        ),
        Ok(w) => (
            dbtl::NoticeLevel::Warning,
            format!("dbt parse OK — {}", warnings_tail(&w)),
        ),
        Err(_) => (
            dbtl::NoticeLevel::Warning,
            "dbt parse OK but the manifest failed to load (kept current data)".to_string(),
        ),
    };
    app.set_notice_level(level, note);
    Ok(())
}
