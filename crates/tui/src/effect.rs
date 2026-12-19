//! Side effects requested by the (pure) reducer and performed by the event loop.
//!
//! The reducer never suspends the terminal, shells out, or touches the
//! filesystem; impure work (open `$EDITOR`, clipboard, reload) is recorded as an
//! [`Effect`] for the loop to perform. Effects-as-data keeps the reducer fully
//! unit-testable and the impure surface tiny.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Suspend the TUI and open this file path in `$EDITOR` / `$VISUAL`.
    OpenEditor(String),
    /// Copy this text to the system clipboard.
    Yank(String),
    /// Re-read the manifest from disk and rebuild the app (preserving selection).
    ReloadManifest,
    /// Write `contents` to a new file at `path` (relative to the cwd). Used by
    /// the exports; never overwrites — when `path` exists the loop writes
    /// `<stem>-1.<ext>`, `<stem>-2.<ext>`, … instead and names it in the toast.
    WriteFile { path: String, contents: String },
    /// Suspend the TUI and run `dbt parse` in the project root, then adopt the
    /// regenerated `target/manifest.json` as the data source (full-fidelity
    /// lineage). The loop resolves the `dbt` executable from `PATH` and
    /// surfaces every failure on the notice channel.
    DbtParse,
}
