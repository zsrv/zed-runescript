//! The `tower-lsp` server implementation.
//!
//! Task 1 wires up lifecycle + text synchronisation only; the feature handlers
//! land in later tasks. Capabilities are advertised **statically** here because
//! Zed does not handle dynamic registration for several of the methods we need
//! (Z§B), and are never advertised as `false` — Zed treats `Some(false)` /
//! `OneOf::Left(false)` as unsupported, so an unsupported capability is simply
//! omitted.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use tokio::sync::RwLock;
use tokio::task::JoinHandle;
use tower_lsp::jsonrpc::{self, Result};
use tower_lsp::lsp_types::*;
use tower_lsp::{Client, LanguageServer};

use crate::config::Settings;
use crate::features;
use crate::filetype::FileKind;
use crate::scan::{self, World, DEBOUNCE_MS};
use crate::{SERVER_NAME, SERVER_VERSION};

/// Completion trigger characters: the union of the reference's runescript
/// triggers (`$ ^ % ~ @ \` > , [ (` and space) and its config triggers
/// (`= , \` >`). Routing per file kind happens server-side.
pub const COMPLETION_TRIGGERS: &[&str] =
    &["$", "^", "%", "~", "@", "`", ">", ",", "[", "(", " ", "="];

/// Signature-help triggers: runescript `( , [` plus config `= ,`.
pub const SIGNATURE_TRIGGERS: &[&str] = &["(", ",", "[", "="];

/// Retrigger characters for signature help.
pub const SIGNATURE_RETRIGGERS: &[&str] = &[","];

/// The file suffixes whose renames we want to hear about, so we can rewrite
/// references to them (design spec, `willRenameFiles`).
pub const WILL_RENAME_GLOB: &str = "**/*.{if,synth,mid,ob2}";

/// The id the watched-file registration is filed under, so it can be
/// unregistered if the workspace folders ever change.
pub const WATCHED_FILES_REGISTRATION: &str = "runescript-watched-files";

/// One document's in-flight debounced rebuild: the generation number that
/// identifies the task, and the task itself.
type PendingRebuild = (u64, JoinHandle<()>);

/// Shared server state.
///
/// Everything the language features read lives in one [`World`] behind a
/// single `RwLock`: the caches are mutually dependent (an identifier's
/// completion entry, its pack id and its references are written together), so
/// separate locks could only ever be taken in lockstep anyway.
pub struct Backend {
    pub client: Client,
    pub world: Arc<RwLock<World>>,
    /// The in-flight debounced rebuild of each edited document
    /// (`eventHandlers.ts:87` — `clearTimeout(pendingTimer)`).
    ///
    /// Each entry carries the generation number of the task that owns it, so
    /// a task can remove *its own* entry when it finishes and never the newer
    /// one that superseded it. Without that removal an entry would outlive the
    /// rebuild it describes, and [`Backend::flush_pending_rebuild`] would
    /// abort-and-repeat a rebuild that had already happened — once per rename,
    /// for the rest of the session, for every file the user had ever typed in.
    debounced: Arc<Mutex<HashMap<Url, PendingRebuild>>>,
    /// Hands out the generation numbers above.
    generation: Arc<AtomicU64>,
    /// `pendingStartLine` / `pendingEndLine` — `mapManager.ts:26-27`: the
    /// widest line span the edits to each `.jm2` have touched since its last
    /// re-parse, accumulated across the debounce window and consumed when it
    /// fires.
    map_edits: Arc<Mutex<HashMap<Url, (u32, u32)>>>,
    /// The last semantic-token response sent for each document, so
    /// `semanticTokens/full/delta` has something to diff against. It lives
    /// outside the world because it is a record of what went *out*, not of
    /// what the workspace contains, and it must survive a rebuild untouched.
    tokens: Arc<features::semantic::TokenCache>,
    /// `workspace.semanticTokens.refreshSupport` — whether the client accepts
    /// [`Backend::refresh_semantic_tokens`]. Set once, in `initialize`.
    semantic_refresh: Arc<AtomicBool>,
}

impl Backend {
    pub fn new(client: Client) -> Backend {
        Backend {
            client,
            world: Arc::new(RwLock::new(World::new())),
            debounced: Arc::new(Mutex::new(HashMap::new())),
            generation: Arc::new(AtomicU64::new(0)),
            map_edits: Arc::new(Mutex::new(HashMap::new())),
            tokens: Arc::new(features::semantic::TokenCache::new()),
            semantic_refresh: Arc::new(AtomicBool::new(false)),
        }
    }

    /// The settings currently in force.
    pub async fn settings(&self) -> Settings {
        self.world.read().await.settings
    }

    /// The first workspace root, if the client gave us one.
    pub async fn primary_root(&self) -> Option<PathBuf> {
        self.world
            .read()
            .await
            .primary_root()
            .map(Path::to_path_buf)
    }

    /// Scan every workspace root, off the async executor.
    ///
    /// The scan is CPU- and IO-bound and holds the world's write lock for its
    /// whole duration, so it runs on a blocking thread; `initialized` awaits it
    /// so that the first log line the client sees is an accurate one.
    async fn scan_workspace(&self) -> scan::ScanStats {
        let world = Arc::clone(&self.world);
        let roots = world.read().await.roots.clone();
        tokio::task::spawn_blocking(move || {
            let mut guard = world.blocking_write();
            // One pass over every folder: a per-folder scan would clear what
            // the previous folder indexed. A client with no workspace folder
            // still gets a usable server; there is simply nothing to index.
            scan::full_scan_roots(&roots, &mut guard)
        })
        .await
        .unwrap_or_default()
    }

    /// Send every `textDocument/publishDiagnostics` the store has waiting.
    ///
    /// Called after the scan and after every rebuild, the debounced one
    /// included — the reference republishes at exactly those points
    /// (`manager.ts:107, 130`), and a retraction triggered by one file's
    /// rebuild lands on a *different* file, so the drain is never restricted to
    /// the file that was rebuilt.
    ///
    /// The lock discipline is [`Backend::read_world`]'s: the store is drained
    /// and the open buffers are copied under a read guard taken on a blocking
    /// thread, and the conversion — which may read a file that is not open —
    /// happens after that guard is gone.
    async fn publish_diagnostics(&self) {
        publish_diagnostics(Arc::clone(&self.world), self.client.clone()).await;
    }

    /// `workspace/semanticTokens/refresh` — tell the client that the tokens of
    /// everything it has open may have changed.
    ///
    /// A semantic token is not a function of the file's own text: whether a
    /// word classifies as a proc, a label or nothing at all depends on what
    /// the *workspace* declares. So a rebuild the client did not ask for — a
    /// watched-file change, a `.git/HEAD` branch switch — silently invalidates
    /// the tokens of every open buffer, and nothing else would ever tell it.
    ///
    /// **Sent on those background rebuilds only**, not after the debounced one
    /// a `didChange` schedules: that rebuild follows an edit the client made
    /// itself, and a client re-requests tokens for a document it just typed
    /// in. A refresh there would be one forced re-request per burst of typing
    /// for an answer the client was about to ask for anyway.
    ///
    /// **Detached**, per the invariant in `main.rs`: this is a server→client
    /// *request*, and no handler may await one.
    fn refresh_semantic_tokens(&self) {
        // The request is only legal if the client advertised
        // `workspace.semanticTokens.refreshSupport`; without it the answer is
        // MethodNotFound, not a refresh.
        if !self.semantic_refresh.load(Ordering::Relaxed) {
            return;
        }
        let client = self.client.clone();
        tokio::spawn(async move {
            if let Err(error) = client.semantic_tokens_refresh().await {
                client
                    .log_message(
                        MessageType::LOG,
                        format!("the client refused a semantic-token refresh ({error})"),
                    )
                    .await;
            }
        });
    }

    /// One `prepareRename` attempt against the world as it stands.
    async fn prepare_rename_now(
        &self,
        uri: &Url,
        at: Position,
    ) -> Result<std::result::Result<PrepareRenameResponse, String>> {
        let world = Arc::clone(&self.world);
        let uri = uri.clone();
        tokio::task::spawn_blocking(move || {
            features::rename::prepare_rename(&world.blocking_read(), &uri, at)
        })
        .await
        .map_err(|_| jsonrpc::Error::internal_error())
    }

    /// Run a document's pending debounced rebuild **now**, if it has one.
    ///
    /// `waitForActiveFileRebuildWithTimeout` — `renameProvider.ts:81-86`, and
    /// the reason it exists: `didChange` puts the new text in the document
    /// store straight away but leaves the rebuild 150ms out
    /// ([`Backend::did_change`]), so a request arriving inside that window
    /// finds an active-file cache describing the *previous* text while it
    /// interprets the client's position against the *current* one. For a
    /// rename that is not cosmetic — the answer is either nothing at all or,
    /// worse, edits placed by stale ranges.
    ///
    /// The reference races a 100ms timeout against the rebuild it is waiting
    /// for; here the rebuild is ours to run, so the pending task is cancelled
    /// and the rebuild done inline instead. Racing would be strictly worse: a
    /// timeout can expire with the cache still stale, and this cannot.
    ///
    /// Cancelling is safe even if the task has already begun. `abort` only
    /// takes effect at an await point, so a rebuild already inside
    /// `spawn_blocking` runs to completion; ours then repeats it, and a rebuild
    /// is idempotent. The diagnostics the aborted task would have published are
    /// published here for the same reason.
    ///
    /// Returns whether anything was pending, so a caller can tell a genuinely
    /// empty answer from one worth asking for again. "Pending" means pending:
    /// a task that has already run removed its own entry as it finished, so a
    /// document that was edited once and left alone is not rebuilt again by
    /// every later rename.
    async fn flush_pending_rebuild(&self, uri: &Url) -> bool {
        let pending = self
            .debounced
            .lock()
            .ok()
            .and_then(|mut pending| pending.remove(uri));
        let Some((_, task)) = pending else {
            return false;
        };
        task.abort();
        let Ok(path) = uri.to_file_path() else {
            return false;
        };
        let world = Arc::clone(&self.world);
        // A map's pending work is its section re-parse, not a rebuild — see
        // [`Backend::did_change`].
        let map_edit = self.take_map_edit(uri, &path);
        let _ = tokio::task::spawn_blocking(move || {
            let mut guard = world.blocking_write();
            match map_edit {
                Some(edit) => scan::edit_map_document(&path, &mut guard, edit),
                None if scan::is_map_file(&path) => {}
                None => {
                    scan::rebuild_file(&path, &mut guard);
                }
            }
        })
        .await;
        self.publish_diagnostics().await;
        true
    }

    /// **Activate the file a request names.**
    ///
    /// LSP has no "the user switched tabs" notification. The reference
    /// extension had one — `onDidChangeActiveTextEditor`
    /// (`eventHandlers.ts:120-160`) — and used it to re-point its single
    /// active-file cache every time the editor's focus moved. A language
    /// server hears only `didOpen`, `didChange` and `didClose`, so returning
    /// to an already-open tab is invisible to it: the cache went on describing
    /// the file last opened or typed in, its guards correctly refused every
    /// position in the file the user was actually looking at, and hover,
    /// definition, references, completion, signature help, rename and semantic
    /// tokens all answered nothing there until the user edited that file or
    /// closed and reopened it.
    ///
    /// The signal LSP *does* give us is the request. A position-based request
    /// names the file the user is interacting with, so serving it begins by
    /// making it active — the same set-active-then-rebuild the reference's
    /// focus change ran, placed *above* the cache guards rather than weakening
    /// them. [`scan::open_document`] is that pair, and with the file as
    /// [`World::active_document`] the rebuild takes `preserve = false` and
    /// re-initialises the cache for it, which is exactly what is wanted.
    ///
    /// **Cost.** Alternating requests between two open files re-activate on
    /// each one, at one single-file rebuild apiece — a parse and a match of
    /// one buffer, on the order of a millisecond at real-corpus scale, where
    /// the whole 2600-file scan measures 2.6s (Task 13). Repeat requests
    /// against the same file take the fast path below and cost one read lock.
    ///
    /// **No IO under the write lock.** The rebuild's text comes from
    /// [`World::text_of`], which prefers the open buffer, and this only ever
    /// runs for a document the client has open — so the write-locked section
    /// reads no file.
    ///
    /// A no-op, beyond the fast-path read, for anything that cannot be the
    /// active document: a URI with no path, a document the client has not
    /// opened, an unmonitored suffix — `.jm2` included, whose features read
    /// the map model and never the active cache — and the common case of the
    /// file already being active.
    async fn ensure_active_document(&self, uri: &Url) {
        let Ok(path) = uri.to_file_path() else {
            return;
        };
        let probe = (uri.clone(), path.clone());
        if !self
            .read_world(move |world| needs_activation(world, &probe.0, &probe.1))
            .await
        {
            return;
        }
        let world = Arc::clone(&self.world);
        let uri = uri.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let mut guard = world.blocking_write();
            // Handlers are serialised (`concurrency_level(1)`, see `main.rs`),
            // so nothing can have moved between the read above and this write;
            // the re-check costs two comparisons and makes that independent of
            // the concurrency level.
            if needs_activation(&guard, &uri, &path) {
                scan::open_document(&path, &mut guard);
            }
        })
        .await;
        // Every other write path publishes, and a rebuild can raise or retract
        // a diagnostic. The drain is idempotent, so an activation that changed
        // nothing sends nothing.
        self.publish_diagnostics().await;
    }

    /// Consume the line span a `.jm2`'s edits have accumulated, if it is one.
    fn take_map_edit(&self, uri: &Url, path: &Path) -> Option<(u32, u32)> {
        if !scan::is_map_file(path) {
            return None;
        }
        self.map_edits
            .lock()
            .ok()
            .and_then(|mut pending| pending.remove(uri))
    }

    /// The write phase of a rename: the cache bookkeeping the reference does
    /// once the edit has gone out (`renameTracking.ts`).
    ///
    /// Short, and IO-free by construction — [`features::rename::RenameCommit`]
    /// holds nothing but names and offsets, all of which were worked out
    /// before the lock was asked for.
    async fn commit_rename(&self, commit: features::rename::RenameCommit) {
        if commit.is_empty() {
            return;
        }
        let world = Arc::clone(&self.world);
        let _ = tokio::task::spawn_blocking(move || {
            features::rename::commit(&mut world.blocking_write(), commit);
        })
        .await;
    }

    /// Run one read-only request against the world.
    ///
    /// The two rules this exists to enforce, both of them the controller's
    /// (Task 6 ruling):
    ///
    /// * **the read lock is taken and released inside the closure, and nothing
    ///   is awaited while it is held** — a handler that awaited under the lock
    ///   could hold off the workspace scan's write lock indefinitely;
    /// * **the wait happens on a blocking thread**, not on the async executor.
    ///   A request that arrives mid-scan finds the write lock held for as long
    ///   as the scan runs; `tokio::sync::RwLock` hands the lock on in order, so
    ///   the request is *delayed* by exactly the rest of the scan and then
    ///   proceeds. There is no path back into the lock from inside the closure,
    ///   so there is nothing to deadlock against, and tower-lsp's four handler
    ///   slots are the only thing a long scan can occupy.
    async fn read_world<T, F>(&self, f: F) -> T
    where
        F: FnOnce(&World) -> T + Send + 'static,
        T: Default + Send + 'static,
    {
        let world = Arc::clone(&self.world);
        tokio::task::spawn_blocking(move || f(&world.blocking_read()))
            .await
            .unwrap_or_default()
    }
}

/// [`Backend::publish_diagnostics`], as a free function so the debounced
/// rebuild — which owns no `&self` — can call it too.
///
/// Both phases run on the *same* blocking thread, and in this order:
/// `take_pending` under the read guard, then `resolve` — which may read a file
/// that is not open — with the guard already dropped. `resolve` used to run on
/// the async executor instead, which put a disk read per unopened file behind
/// every debounced rebuild, i.e. after every burst of typing.
async fn publish_diagnostics(world: Arc<RwLock<World>>, client: Client) {
    let resolved = tokio::task::spawn_blocking(move || {
        // The guard is a temporary of this statement and is gone by the next.
        let pending = features::diagnostics::take_pending(&world.blocking_read());
        pending.resolve()
    })
    .await
    .unwrap_or_default();
    for (uri, diagnostics) in resolved {
        client.publish_diagnostics(uri, diagnostics, None).await;
    }
}

/// Whether [`Backend::ensure_active_document`] has work to do for `path`.
///
/// **Both halves of "active" are checked**, because different things set them
/// and they can legitimately disagree: `didChange` names the active document
/// without rebuilding it (the rebuild is [`DEBOUNCE_MS`] out), and opening a
/// `.jm2` names an active document the active-file cache never comes to hold.
/// The post-condition of an activation is that both describe the file the
/// request named — which is what [`scan::rebuild_file`]'s `preserve` test and
/// every cache guard read, respectively.
///
/// The debounce is not defeated by this. A file that is already the active
/// *cache*'s file stays on the fast path however stale its text is, so typing
/// still costs one rebuild per burst and [`Backend::flush_pending_rebuild`]
/// remains the thing that catches the window up.
fn needs_activation(world: &World, uri: &Url, path: &Path) -> bool {
    // `isValidFile` — nothing else has an active-file cache to point at.
    scan::is_monitored(path)
        // The buffer is what the rebuild would read; a file the client has not
        // opened is not a file the user is looking at.
        && world.docs.contains(uri)
        && (world.active_document.as_deref() != Some(path) || !world.caches.active.is_for(path))
}

/// The `didChangeWatchedFiles` registration — V§2.5 loose ends, Z§B.
///
/// Zed supports this method and does the watching itself, so the file-type
/// glob is a plain relative string, which it applies per worktree.
///
/// Two kinds of watcher, because they watch for different reasons: every file
/// type the extension knows (`allFileTypes`, `eventHandlers.ts:26-27`), and
/// `.git/HEAD`, whose change means a branch switch and therefore a full rescan
/// (`eventHandlers.ts:28-29, 206-209`).
///
/// **The `.git/HEAD` watcher must be an absolute path, one per workspace
/// root** (controller ruling; the plan's `**/.git/HEAD` was defective). An
/// unrooted glob in Zed is matched against worktree *scan* events
/// (`lsp_store.rs:3939-3952`), and `.git` sits in Zed's default
/// `file_scan_exclusions`, so events for it never arrive — the watch could
/// never fire. An absolute path instead takes the `watched.abs_paths` branch
/// (`lsp_store.rs:3953-3970`), which registers its own fs watcher and bypasses
/// the scan exclusions.
pub fn watched_files_registration(roots: &[PathBuf]) -> Registration {
    let suffixes = scan::all_file_types().join(",");
    let mut watchers = vec![FileSystemWatcher {
        glob_pattern: GlobPattern::String(format!("**/*.{{{suffixes}}}")),
        kind: None,
    }];
    watchers.extend(roots.iter().map(|root| FileSystemWatcher {
        glob_pattern: GlobPattern::String(git_head_path(root)),
        kind: None,
    }));
    Registration {
        id: WATCHED_FILES_REGISTRATION.to_string(),
        method: "workspace/didChangeWatchedFiles".to_string(),
        register_options: serde_json::to_value(DidChangeWatchedFilesRegistrationOptions {
            watchers,
        })
        .ok(),
    }
}

/// The absolute `.git/HEAD` of a workspace root, as a watcher pattern.
///
/// Forward slashes throughout: LSP globs (and Zed's parser) speak them, and
/// [`is_git_head`] reads the notification's path back through `Url`, not
/// through this string.
fn git_head_path(root: &Path) -> String {
    let root = root.to_string_lossy().replace('\\', "/");
    format!("{}/.git/HEAD", root.trim_end_matches('/'))
}

/// `onGitBranchChange` — `eventHandlers.ts:206-209`: any `.git/HEAD` write is
/// a branch switch, and the whole cache is rebuilt.
///
/// Matching on the path's last two components, so it recognises the absolute
/// form the watchers now register just as it does a relative one.
fn is_git_head(path: &Path) -> bool {
    let mut parts = path.components().rev();
    parts.next().is_some_and(|last| last.as_os_str() == "HEAD")
        && parts.next().is_some_and(|dir| dir.as_os_str() == ".git")
}

/// Everything this server tells the client it can do.
///
/// Nothing is deliberately absent any more: Task 12 added the last of them,
/// `semanticTokensProvider`, whose legend could not be advertised before the
/// provider that fills it existed.
///
/// `codeLensProvider` and `executeCommandProvider` arrived together in Task 11
/// and are inseparable: a lens carries a `Command`, and Zed will only execute
/// a command the server has advertised (Z§B). The command is executed *here*
/// — the handler answers by asking the client to reveal the target line — so
/// the pair needs nothing on the client side.
pub fn server_capabilities() -> ServerCapabilities {
    ServerCapabilities {
        text_document_sync: Some(TextDocumentSyncCapability::Kind(TextDocumentSyncKind::FULL)),
        hover_provider: Some(HoverProviderCapability::Simple(true)),
        definition_provider: Some(OneOf::Left(true)),
        references_provider: Some(OneOf::Left(true)),
        rename_provider: Some(OneOf::Right(RenameOptions {
            prepare_provider: Some(true),
            work_done_progress_options: WorkDoneProgressOptions::default(),
        })),
        completion_provider: Some(CompletionOptions {
            resolve_provider: Some(false),
            trigger_characters: Some(COMPLETION_TRIGGERS.iter().map(|s| s.to_string()).collect()),
            all_commit_characters: None,
            work_done_progress_options: WorkDoneProgressOptions::default(),
            completion_item: None,
        }),
        signature_help_provider: Some(SignatureHelpOptions {
            trigger_characters: Some(SIGNATURE_TRIGGERS.iter().map(|s| s.to_string()).collect()),
            retrigger_characters: Some(
                SIGNATURE_RETRIGGERS.iter().map(|s| s.to_string()).collect(),
            ),
            work_done_progress_options: WorkDoneProgressOptions::default(),
        }),
        inlay_hint_provider: Some(OneOf::Left(true)),
        color_provider: Some(ColorProviderCapability::Simple(true)),
        // `full` **and** `full/delta`; no `range` provider, because the
        // reference has no range-restricted variant and computing one would
        // mean re-deriving the relative encoding from a partial token list.
        // `SemanticTokensOptions` rather than the registration form: this
        // server registers statically (Z§B).
        semantic_tokens_provider: Some(SemanticTokensServerCapabilities::SemanticTokensOptions(
            SemanticTokensOptions {
                work_done_progress_options: WorkDoneProgressOptions::default(),
                legend: features::semantic::legend(),
                range: None,
                full: Some(SemanticTokensFullOptions::Delta { delta: Some(true) }),
            },
        )),
        // `resolve_provider` is omitted rather than `Some(false)`: every lens
        // is complete when it is sent, and Zed reads `false` as unsupported.
        code_lens_provider: Some(CodeLensOptions {
            resolve_provider: None,
        }),
        execute_command_provider: Some(ExecuteCommandOptions {
            commands: vec![features::code_lens::JUMP_TO_MAP_SECTION.to_string()],
            work_done_progress_options: WorkDoneProgressOptions::default(),
        }),
        workspace: Some(WorkspaceServerCapabilities {
            workspace_folders: Some(WorkspaceFoldersServerCapabilities {
                supported: Some(true),
                change_notifications: Some(OneOf::Left(true)),
            }),
            file_operations: Some(WorkspaceFileOperationsServerCapabilities {
                will_rename: Some(FileOperationRegistrationOptions {
                    filters: vec![FileOperationFilter {
                        scheme: Some("file".to_string()),
                        pattern: FileOperationPattern {
                            glob: WILL_RENAME_GLOB.to_string(),
                            matches: Some(FileOperationPatternKind::File),
                            options: None,
                        },
                    }],
                }),
                ..WorkspaceFileOperationsServerCapabilities::default()
            }),
        }),
        ..ServerCapabilities::default()
    }
}

/// Workspace roots from an `InitializeParams`, newest LSP field first.
fn workspace_roots(params: &InitializeParams) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(folders) = &params.workspace_folders {
        for folder in folders {
            if let Ok(path) = folder.uri.to_file_path() {
                roots.push(path);
            }
        }
    }
    if roots.is_empty() {
        #[allow(deprecated)]
        if let Some(uri) = &params.root_uri {
            if let Ok(path) = uri.to_file_path() {
                roots.push(path);
            }
        }
    }
    roots
}

/// Apply a `workspace/didChangeWorkspaceFolders` event to the root list.
///
/// Removals first, then additions, and an addition that is already a root is
/// not duplicated: a client is entitled to describe a folder being *moved* as
/// one removal plus one addition, and the two may name the same path.
///
/// Returns whether the list actually changed, so a no-op event costs no rescan.
fn apply_folder_change(roots: &mut Vec<PathBuf>, event: &WorkspaceFoldersChangeEvent) -> bool {
    let before = roots.clone();
    let removed: Vec<PathBuf> = event
        .removed
        .iter()
        .filter_map(|folder| folder.uri.to_file_path().ok())
        .collect();
    roots.retain(|root| !removed.contains(root));
    for folder in &event.added {
        let Ok(path) = folder.uri.to_file_path() else {
            continue;
        };
        if !roots.contains(&path) {
            roots.push(path);
        }
    }
    *roots != before
}

/// Whether the client will accept `workspace/semanticTokens/refresh` —
/// `workspace.semanticTokens.refreshSupport` (LSP 3.17 §Semantic Tokens).
///
/// Absent means no: the refresh is a request, and a client that never
/// advertised it answers MethodNotFound rather than repainting.
fn semantic_refresh_supported(params: &InitializeParams) -> bool {
    params
        .capabilities
        .workspace
        .as_ref()
        .and_then(|workspace| workspace.semantic_tokens.as_ref())
        .and_then(|tokens| tokens.refresh_support)
        .unwrap_or(false)
}

#[tower_lsp::async_trait]
impl LanguageServer for Backend {
    async fn initialize(&self, params: InitializeParams) -> Result<InitializeResult> {
        self.semantic_refresh
            .store(semantic_refresh_supported(&params), Ordering::Relaxed);
        {
            let mut world = self.world.write().await;
            world.settings = Settings::from_value(params.initialization_options.as_ref());
            world.roots = workspace_roots(&params);
            // The diagnostics store is both the scan's observer and hover's
            // suppression source, so it has to exist before the first scan.
            features::diagnostics::Diagnostics::install(&mut world);
        }

        Ok(InitializeResult {
            capabilities: server_capabilities(),
            server_info: Some(ServerInfo {
                name: SERVER_NAME.to_string(),
                version: Some(SERVER_VERSION.to_string()),
            }),
        })
    }

    async fn initialized(&self, _: InitializedParams) {
        self.client
            .log_message(
                MessageType::INFO,
                format!("{SERVER_NAME} {SERVER_VERSION} initialized"),
            )
            .await;

        // Zed registers the watchers and watches on our behalf (Z§B).
        //
        // Deliberately *not* awaited here: `register_capability` resolves only
        // when the client answers, and nothing about indexing the workspace
        // depends on that answer. Awaiting it would let a slow (or silent)
        // client hold up the whole scan.
        let client = self.client.clone();
        let roots = self.world.read().await.roots.clone();
        tokio::spawn(async move {
            if let Err(error) = client
                .register_capability(vec![watched_files_registration(&roots)])
                .await
            {
                client
                    .log_message(
                        MessageType::WARNING,
                        format!(
                            "client refused the file watchers ({error}); \
                             external edits will not be picked up"
                        ),
                    )
                    .await;
            }
        });

        let stats = self.scan_workspace().await;
        // `rebuildFileDiagnostics` ran per file during the scan
        // (`manager.ts:107`); this is where the results reach the client.
        self.publish_diagnostics().await;
        self.client
            .log_message(
                MessageType::INFO,
                format!(
                    "workspace scan complete: {} files, {} identifiers",
                    stats.files, stats.identifiers
                ),
            )
            .await;
    }

    async fn shutdown(&self) -> Result<()> {
        Ok(())
    }

    /// `workspace/didChangeWorkspaceFolders` — the other half of the
    /// `workspaceFolders.changeNotifications` capability this server
    /// advertises.
    ///
    /// Zed gates the notification on exactly that capability and sends it
    /// whenever a folder is added to or removed from the project
    /// (`crates/lsp/src/lsp.rs:1637-1663`). [`World::roots`] was otherwise
    /// written once, in `initialize`, so an added folder was never scanned,
    /// never watched and never diagnosed — silently, since nothing about the
    /// server looked broken.
    ///
    /// **Semantics: a full rescan of the new root set, in either direction.**
    /// Folding an added root into the existing index is not merely harder, it
    /// is wrong. A root's files contribute word exceptions — from the
    /// project-file names (`projectFilesCache.ts:20-22`) and from every
    /// `[header]` line — and a word exception changes how *every* file in the
    /// workspace tokenizes; the declarations pass then has to run over all of
    /// them before the reference pass can resolve anything. So an added folder
    /// can change the matching of files in the folders that were already
    /// there, and only a scan of everything gets that right.
    ///
    /// A removal is the same argument backwards, and it gets the retraction
    /// for free: [`scan::full_scan_roots`] opens with `clearAll`, which marks
    /// every published file dirty, so the removed root's diagnostics go out as
    /// empty lists on the publish below. Its identifiers are gone with the
    /// caches, and [`World::in_workspace`] now refuses its files, which is the
    /// gate every feature opens with.
    ///
    /// The watched-file registration is replaced rather than added to: the
    /// `.git/HEAD` watch is one absolute path per root (see
    /// [`watched_files_registration`]), so the whole set changes with the
    /// roots. Unregister-then-register under the same id, detached, per the
    /// invariant in `main.rs`.
    async fn did_change_workspace_folders(&self, params: DidChangeWorkspaceFoldersParams) {
        let roots = {
            let mut world = self.world.write().await;
            if !apply_folder_change(&mut world.roots, &params.event) {
                return;
            }
            world.roots.clone()
        };

        let client = self.client.clone();
        let watched = roots.clone();
        tokio::spawn(async move {
            let unregistered = client
                .unregister_capability(vec![Unregistration {
                    id: WATCHED_FILES_REGISTRATION.to_string(),
                    method: "workspace/didChangeWatchedFiles".to_string(),
                }])
                .await;
            // A client that never accepted the first registration has nothing
            // to unregister; that is not a reason to skip the new one.
            if let Err(error) = unregistered {
                client
                    .log_message(
                        MessageType::LOG,
                        format!("client would not drop the old file watchers ({error})"),
                    )
                    .await;
            }
            if let Err(error) = client
                .register_capability(vec![watched_files_registration(&watched)])
                .await
            {
                client
                    .log_message(
                        MessageType::WARNING,
                        format!(
                            "client refused the file watchers for the new workspace \
                             folders ({error}); external edits will not be picked up"
                        ),
                    )
                    .await;
            }
        });

        let stats = self.scan_workspace().await;
        self.publish_diagnostics().await;
        self.client
            .log_message(
                MessageType::INFO,
                format!(
                    "workspace folders changed; rescanned {} folders: {} files, {} identifiers",
                    roots.len(),
                    stats.files,
                    stats.identifiers
                ),
            )
            .await;
        // Every open buffer's tokens were computed against the old root set.
        self.refresh_semantic_tokens();
    }

    async fn hover(&self, params: HoverParams) -> Result<Option<Hover>> {
        let position = params.text_document_position_params;
        let uri = position.text_document.uri;
        let at = position.position;
        self.ensure_active_document(&uri).await;
        Ok(self
            .read_world(move |world| features::hover::hover(world, &uri, at))
            .await)
    }

    async fn goto_definition(
        &self,
        params: GotoDefinitionParams,
    ) -> Result<Option<GotoDefinitionResponse>> {
        let position = params.text_document_position_params;
        let uri = position.text_document.uri;
        let at = position.position;
        self.ensure_active_document(&uri).await;
        // `resolve_one` runs *after* `read_world` has dropped the guard — it
        // may have to read the declaring file to convert its columns — and on
        // a blocking thread, because that read is disk IO and this is the
        // async executor.
        let pending = self
            .read_world(move |world| features::definition::definition(world, &uri, at))
            .await;
        let location = tokio::task::spawn_blocking(move || {
            pending.and_then(features::PendingLocations::resolve_one)
        })
        .await
        .unwrap_or_default();
        Ok(location.map(GotoDefinitionResponse::Scalar))
    }

    async fn references(&self, params: ReferenceParams) -> Result<Option<Vec<Location>>> {
        let uri = params.text_document_position.text_document.uri;
        let at = params.text_document_position.position;
        let include_declaration = params.context.include_declaration;
        self.ensure_active_document(&uri).await;
        // Likewise: the guard is gone before any of the referencing files that
        // are not open is read, and the reading — which for a widely
        // referenced identifier is hundreds of files — happens on a blocking
        // thread rather than on the async executor.
        let pending = self
            .read_world(move |world| {
                features::references::references(world, &uri, at, include_declaration)
            })
            .await;
        let locations = tokio::task::spawn_blocking(move || pending.resolve())
            .await
            .unwrap_or_default();
        Ok(Some(locations))
    }

    /// The completion providers — V§6.
    ///
    /// Zed does send a `context` (`crates/editor/src/completions.rs:529-534`),
    /// but the plan requires this to work without one: an absent context
    /// becomes [`features::completion::Trigger::Unknown`], which infers the
    /// trigger from the character before the cursor.
    ///
    /// Every position and text edit is converted inside the closure, against
    /// the request's own open buffer — no file is read under the guard.
    async fn completion(&self, params: CompletionParams) -> Result<Option<CompletionResponse>> {
        let position = params.text_document_position;
        let uri = position.text_document.uri;
        let at = position.position;
        let trigger = features::completion::Trigger::from_context(params.context.as_ref());
        self.ensure_active_document(&uri).await;
        let items = self
            .read_world(move |world| features::completion::completion(world, &uri, at, trigger))
            .await;
        Ok((!items.is_empty()).then_some(CompletionResponse::Array(items)))
    }

    /// The signature-help providers — V§7. Zed sends no `context` (Z§B), and
    /// neither reference provider reads one.
    async fn signature_help(&self, params: SignatureHelpParams) -> Result<Option<SignatureHelp>> {
        let position = params.text_document_position_params;
        let uri = position.text_document.uri;
        let at = position.position;
        self.ensure_active_document(&uri).await;
        Ok(self
            .read_world(move |world| features::signature::signature_help(world, &uri, at))
            .await)
    }

    /// `textDocument/inlayHint` — the five decoration managers of V§10 plus
    /// the `.jm2` annotations of V§13.
    async fn inlay_hint(&self, params: InlayHintParams) -> Result<Option<Vec<InlayHint>>> {
        let uri = params.text_document.uri;
        let range = params.range;
        let hints = self
            .read_world(move |world| features::inlay::inlay_hints(world, &uri, range))
            .await;
        Ok(Some(hints))
    }

    /// `textDocument/documentColor` — V§11. Zed renders these as inline
    /// swatches.
    async fn document_color(&self, params: DocumentColorParams) -> Result<Vec<ColorInformation>> {
        let uri = params.text_document.uri;
        Ok(self
            .read_world(move |world| {
                let Ok(path) = uri.to_file_path() else {
                    return Vec::new();
                };
                let Some(kind) = FileKind::from_path(&path) else {
                    return Vec::new();
                };
                // The open buffer only: a colour is a decoration of what the
                // user is looking at, and reading the file here would put IO
                // inside the world's read guard.
                let Some(doc) = world.docs.borrow(&uri) else {
                    return Vec::new();
                };
                features::colors::document_colors(kind, &doc.text)
            })
            .await)
    }

    /// `textDocument/colorPresentation` — V§11.
    ///
    /// Zed has no UI that sends this yet, so it is unreachable there today;
    /// it is implemented because the request is half of the colour protocol
    /// and a client that grows the UI must find a server that answers.
    ///
    /// No world state is involved — the codec is a pure function of the file
    /// kind — so this does not take the read lock at all.
    async fn color_presentation(
        &self,
        params: ColorPresentationParams,
    ) -> Result<Vec<ColorPresentation>> {
        let Ok(path) = params.text_document.uri.to_file_path() else {
            return Ok(Vec::new());
        };
        let Some(kind) = FileKind::from_path(&path) else {
            return Ok(Vec::new());
        };
        Ok(features::colors::color_presentations(
            kind,
            params.color,
            params.range,
        ))
    }

    /// `textDocument/semanticTokens/full` — V§3.2, V§12.
    async fn semantic_tokens_full(
        &self,
        params: SemanticTokensParams,
    ) -> Result<Option<SemanticTokensResult>> {
        let uri = params.text_document.uri;
        let held = uri.clone();
        self.ensure_active_document(&uri).await;
        let tokens = self
            .read_world(move |world| features::semantic::semantic_tokens(world, &held))
            .await;
        Ok(Some(SemanticTokensResult::Tokens(
            self.tokens.full(&uri, tokens),
        )))
    }

    /// `textDocument/semanticTokens/full/delta`.
    ///
    /// The tokens are recomputed either way — they are cheap, and the world
    /// may have been rebuilt since the last response — and then diffed against
    /// what was last sent for this document. A `previousResultId` this server
    /// no longer holds falls back to the full response, as the protocol
    /// prescribes.
    async fn semantic_tokens_full_delta(
        &self,
        params: SemanticTokensDeltaParams,
    ) -> Result<Option<SemanticTokensFullDeltaResult>> {
        let uri = params.text_document.uri;
        let held = uri.clone();
        self.ensure_active_document(&uri).await;
        let tokens = self
            .read_world(move |world| features::semantic::semantic_tokens(world, &held))
            .await;
        Ok(Some(
            match self.tokens.delta(&uri, &params.previous_result_id, tokens) {
                Ok(delta) => SemanticTokensFullDeltaResult::TokensDelta(delta),
                Err(full) => SemanticTokensFullDeltaResult::Tokens(full),
            },
        ))
    }

    /// `textDocument/codeLens` — the `.jm2` section jumps (V§13).
    async fn code_lens(&self, params: CodeLensParams) -> Result<Option<Vec<CodeLens>>> {
        let uri = params.text_document.uri;
        let lenses = self
            .read_world(move |world| features::code_lens::code_lens(world, &uri))
            .await;
        Ok(Some(lenses))
    }

    /// `workspace/executeCommand` — the other half of the code lens.
    ///
    /// `jumpToMapSection` (`commands.ts:98-104`) moves the editor's selection
    /// and reveals it. A server cannot touch the editor, so it asks:
    /// `window/showDocument` with a selection at the target line is the
    /// LSP-native form of exactly that, and it needs no client-side command
    /// implementation — which is what makes the lens work in Zed.
    ///
    /// A failure to show is logged, not returned: the user asked to jump, and
    /// an error dialog would be a worse answer than a line that did not move.
    ///
    /// **The `show_document` request is detached**, per the invariant in
    /// `main.rs`. It is a server→client request, this handler occupies the
    /// server's one message slot, and tower-lsp's server→client channel holds
    /// 100 messages: awaiting the client's answer from in here would, behind a
    /// full channel, deadlock the server permanently. Nothing about the
    /// command's own answer — always `null` — depends on it.
    async fn execute_command(&self, params: ExecuteCommandParams) -> Result<Option<Value>> {
        if params.command != features::code_lens::JUMP_TO_MAP_SECTION {
            self.client
                .log_message(
                    MessageType::WARNING,
                    format!("unknown command: {}", params.command),
                )
                .await;
            return Ok(None);
        }
        let Some((uri, line)) = features::code_lens::jump_target(&params.arguments) else {
            self.client
                .log_message(
                    MessageType::WARNING,
                    format!(
                        "{} needs [uri, line], got {:?}",
                        params.command, params.arguments
                    ),
                )
                .await;
            return Ok(None);
        };
        let at = Position { line, character: 0 };
        let client = self.client.clone();
        tokio::spawn(async move {
            if let Err(error) = client
                .show_document(ShowDocumentParams {
                    uri,
                    external: None,
                    take_focus: Some(true),
                    selection: Some(Range { start: at, end: at }),
                })
                .await
            {
                client
                    .log_message(
                        MessageType::WARNING,
                        format!("the client would not reveal the map section ({error})"),
                    )
                    .await;
            }
        });
        Ok(None)
    }

    /// `prepareRename` — V§8. Cache-only, so it runs entirely under the read
    /// guard; the refusals are the reference's error strings, verbatim.
    ///
    /// `getRenameItem` (`renameProvider.ts:71-74`): a lookup that found
    /// nothing is tried once more after the document's pending rebuild has
    /// been flushed, because "nothing here" and "nothing here *yet*" are the
    /// same answer from inside the debounce window. See
    /// [`Backend::flush_pending_rebuild`].
    ///
    /// **Activation comes first**, and the two are complementary rather than
    /// redundant: activation decides *which* file the cache describes, the
    /// flush decides *how current* it is. In that order the flush's rebuild
    /// always runs with the target file active, so it takes the `preserve =
    /// false` branch and re-initialises the cache for it; the other order
    /// would have the flush snapshot-and-restore some other file's cache,
    /// which activation would then have to undo.
    async fn prepare_rename(
        &self,
        params: TextDocumentPositionParams,
    ) -> Result<Option<PrepareRenameResponse>> {
        let uri = params.text_document.uri;
        let at = params.position;
        self.ensure_active_document(&uri).await;
        let answer = self.prepare_rename_now(&uri, at).await?;
        let answer = match &answer {
            Err(message)
                if message == features::rename::CANNOT_RENAME
                    && self.flush_pending_rebuild(&uri).await =>
            {
                self.prepare_rename_now(&uri, at).await?
            }
            _ => answer,
        };
        answer.map(Some).map_err(rename_failed)
    }

    /// `provideRenameEdits` — V§8, in the three phases
    /// [`features::rename`] documents: plan under the read guard, resolve
    /// (which reads files) with the guard gone, then the cache bookkeeping
    /// under the write guard.
    async fn rename(&self, params: RenameParams) -> Result<Option<WorkspaceEdit>> {
        let position = params.text_document_position;
        let uri = position.text_document.uri;
        let at = position.position;
        let new_name = params.new_name;

        // Activation, then the flush — see `prepare_rename` for why that
        // order. A rename in a file the user has come back to, with an older
        // edit of it still inside the debounce window, ends up with that file
        // both active and current.
        self.ensure_active_document(&uri).await;
        // Unconditionally, and *before* planning rather than after a failure:
        // a stale active-file cache does not only lose the match, it can hand
        // back one whose ranges point at where the text used to be, and edits
        // built from those would be placed wrong.
        self.flush_pending_rebuild(&uri).await;

        let world = Arc::clone(&self.world);
        let plan = tokio::task::spawn_blocking(move || {
            features::rename::plan(&world.blocking_read(), &uri, at, &new_name)
        })
        .await
        .map_err(|_| jsonrpc::Error::internal_error())?
        .map_err(rename_failed)?;

        // The guard is gone: this globs the workspace and reads the lines of
        // every file the client does not have open.
        let (edit, commit) = tokio::task::spawn_blocking(move || plan.resolve())
            .await
            .map_err(|_| jsonrpc::Error::internal_error())?
            .map_err(rename_failed)?;

        self.commit_rename(commit).await;
        Ok(Some(edit))
    }

    /// `workspace/willRenameFiles` — the reverse direction
    /// (`eventHandlers.ts:188-204`).
    ///
    /// Zed sends this *before* it renames the file and applies whatever comes
    /// back (`lsp_store.rs:10963-11040`), so the answer carries the reference
    /// rewrites only — never a rename of the file the client is already
    /// moving. A file the reference would skip, or a collision, produces no
    /// edit rather than an error: the file rename itself is the user's, and
    /// failing the request would only make Zed log and carry on regardless.
    async fn will_rename_files(&self, params: RenameFilesParams) -> Result<Option<WorkspaceEdit>> {
        let mut edits = Vec::new();
        for file in params.files {
            let (Ok(old), Ok(new)) = (
                Url::parse(&file.old_uri).map_err(drop).and_then(url_path),
                Url::parse(&file.new_uri).map_err(drop).and_then(url_path),
            ) else {
                continue;
            };
            let world = Arc::clone(&self.world);
            let planned = tokio::task::spawn_blocking(move || {
                features::rename::plan_file_rename(&world.blocking_read(), &old, &new)
            })
            .await
            .map_err(|_| jsonrpc::Error::internal_error())?;
            let plan = match planned {
                Ok(Some(plan)) => plan,
                Ok(None) => continue,
                Err(message) => {
                    self.client
                        .log_message(
                            MessageType::WARNING,
                            format!("not updating references for {}: {message}", file.old_uri),
                        )
                        .await;
                    continue;
                }
            };
            let resolved = tokio::task::spawn_blocking(move || plan.resolve())
                .await
                .map_err(|_| jsonrpc::Error::internal_error())?;
            match resolved {
                Ok((edit, commit)) => {
                    self.commit_rename(commit).await;
                    edits.push(edit);
                }
                Err(message) => {
                    self.client
                        .log_message(
                            MessageType::WARNING,
                            format!("not updating references for {}: {message}", file.old_uri),
                        )
                        .await;
                }
            }
        }
        Ok(features::rename::merge(edits))
    }

    async fn did_open(&self, params: DidOpenTextDocumentParams) {
        let doc = params.text_document;
        self.world
            .write()
            .await
            .docs
            .open(doc.uri.clone(), doc.text, doc.version);

        if kind_of(&doc.uri, &doc.language_id).is_none() {
            self.client
                .log_message(
                    MessageType::LOG,
                    format!("ignoring unrecognised document kind: {}", doc.uri),
                )
                .await;
            return;
        }

        // `onActiveDocumentChange` — `eventHandlers.ts:120-160`: the opened
        // document becomes the active one and is rebuilt from its buffer,
        // which is what makes the active-file cache hold it.
        if let Ok(path) = doc.uri.to_file_path() {
            let world = Arc::clone(&self.world);
            let _ = tokio::task::spawn_blocking(move || {
                scan::open_document(&path, &mut world.blocking_write());
            })
            .await;
            self.publish_diagnostics().await;
        }
    }

    async fn did_change(&self, params: DidChangeTextDocumentParams) {
        // Full sync: the last change carries the whole document.
        let Some(change) = params.content_changes.into_iter().next_back() else {
            return;
        };
        let uri = params.text_document.uri;
        let path = uri.to_file_path().ok();
        let is_map = path.as_deref().is_some_and(scan::is_map_file);
        {
            let mut world = self.world.write().await;
            // `handleMapFileEdited` — `mapManager.ts:126-144`: widen this
            // map's pending line span before the buffer is replaced, since
            // full sync gives us the two texts and no ranges.
            if is_map {
                let touched = world
                    .docs
                    .borrow(&uri)
                    .and_then(|doc| crate::maps::changed_line_range(&doc.text, &change.text));
                if let (Some((start, end)), Ok(mut pending)) = (touched, self.map_edits.lock()) {
                    let widened = pending.get(&uri).map_or((start, end), |(from, until)| {
                        (start.min(*from), end.max(*until))
                    });
                    pending.insert(uri.clone(), widened);
                }
            }
            world
                .docs
                .change(&uri, change.text, params.text_document.version);
            // The document being typed in is by definition the active one —
            // set now, not when the debounce fires, so a rebuild of some other
            // file in between preserves the right cache.
            if let Some(path) = &path {
                scan::set_active_document(path, &mut world);
            }
        }

        let Some(path) = path else {
            return;
        };

        // `onActiveFileTextChange` — `eventHandlers.ts:87-108`: rebuild 150ms
        // after the last keystroke, and let a newer edit supersede this one.
        let world = Arc::clone(&self.world);
        let client = self.client.clone();
        let map_edits = Arc::clone(&self.map_edits);
        let debounced = Arc::clone(&self.debounced);
        let pending_uri = uri.clone();
        // Allocated before the spawn so the task can recognise its own entry
        // in `debounced` and clean it up when it is done.
        let generation = self.generation.fetch_add(1, Ordering::Relaxed);
        let task = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(DEBOUNCE_MS)).await;
            // `flushPendingEdits` — `mapManager.ts:181-195`: the accumulated
            // span is taken here, so an edit that arrives first and a rebuild
            // that is superseded cannot lose it.
            let map_edit = is_map
                .then(|| {
                    map_edits
                        .lock()
                        .ok()
                        .and_then(|mut pending| pending.remove(&pending_uri))
                })
                .flatten();
            let held = Arc::clone(&world);
            let _ = tokio::task::spawn_blocking(move || {
                let mut guard = held.blocking_write();
                match map_edit {
                    Some(edit) => scan::edit_map_document(&path, &mut guard, edit),
                    None if is_map => {}
                    None => {
                        scan::rebuild_file(&path, &mut guard);
                    }
                }
            })
            .await;
            // The debounced path publishes like every other rebuild.
            publish_diagnostics(world, client).await;
            // Nothing else retires a finished entry, and one left behind makes
            // every later `flush_pending_rebuild` for this document abort and
            // repeat a rebuild that already happened. Only *our own* entry is
            // removed: a newer `didChange` may have replaced it while we ran,
            // and that rebuild is still owed.
            if let Ok(mut pending) = debounced.lock() {
                if pending
                    .get(&pending_uri)
                    .is_some_and(|(owner, _)| *owner == generation)
                {
                    pending.remove(&pending_uri);
                }
            }
        });
        let superseded = self
            .debounced
            .lock()
            .ok()
            .and_then(|mut pending| pending.insert(uri, (generation, task)));
        if let Some((_, superseded)) = superseded {
            superseded.abort();
        }
    }

    async fn did_close(&self, params: DidCloseTextDocumentParams) {
        let uri = params.text_document.uri;
        if let Some((_, task)) = self
            .debounced
            .lock()
            .ok()
            .and_then(|mut pending| pending.remove(&uri))
        {
            task.abort();
        }
        // Whatever that task would have re-parsed goes with it: the model is
        // about to be dropped.
        if let Ok(mut pending) = self.map_edits.lock() {
            pending.remove(&uri);
        }
        // The next `full` for this document starts a fresh result-id chain,
        // and holding the old tokens would only grow with every file the user
        // visits.
        self.tokens.forget(&uri);
        let path = uri.to_file_path().ok();
        self.world.write().await.docs.close(&uri);

        // The buffer is gone; whatever is on disk is now the truth, and the
        // closed document stops being the active one.
        if let Some(path) = path {
            let world = Arc::clone(&self.world);
            let _ = tokio::task::spawn_blocking(move || {
                scan::close_document(&path, &mut world.blocking_write());
            })
            .await;
            self.publish_diagnostics().await;
        }
    }

    /// `fileWatcher.onDidChange/Create/Delete` and the git-branch watcher —
    /// `eventHandlers.ts:29-32, 162-209`.
    async fn did_change_watched_files(&self, params: DidChangeWatchedFilesParams) {
        let paths: Vec<(FileChangeType, PathBuf)> = params
            .changes
            .into_iter()
            .filter_map(|event| event.uri.to_file_path().ok().map(|path| (event.typ, path)))
            .collect();

        // A branch switch invalidates everything, so it wins over any other
        // event in the same batch.
        if paths.iter().any(|(_, path)| is_git_head(path)) {
            let stats = self.scan_workspace().await;
            self.publish_diagnostics().await;
            self.client
                .log_message(
                    MessageType::INFO,
                    format!(
                        "git branch changed; rescanned {} files, {} identifiers",
                        stats.files, stats.identifiers
                    ),
                )
                .await;
            // Every identifier in the workspace may have changed meaning.
            self.refresh_semantic_tokens();
            return;
        }

        if paths.is_empty() {
            return;
        }

        let world = Arc::clone(&self.world);
        let open: Vec<PathBuf> = {
            let guard = world.read().await;
            guard
                .docs
                .iter()
                .filter_map(|(uri, _)| uri.to_file_path().ok())
                .collect()
        };
        let _ = tokio::task::spawn_blocking(move || {
            let mut guard = world.blocking_write();
            for (change, path) in paths {
                match change {
                    FileChangeType::DELETED => {
                        scan::delete_file(&path, &mut guard);
                    }
                    FileChangeType::CREATED => {
                        scan::create_file(&path, &mut guard);
                    }
                    // `:181` — an open document's edits arrive through
                    // `didChange`, which owns its debounced rebuild.
                    _ if open.contains(&path) => {}
                    _ => {
                        scan::rebuild_file(&path, &mut guard);
                    }
                }
            }
        })
        .await;
        self.publish_diagnostics().await;
        // A file changed on disk without the client's involvement, so the
        // tokens of what it has open may no longer be what it was sent.
        self.refresh_semantic_tokens();
    }
}

/// A rename that cannot be performed, as a JSON-RPC error carrying the
/// reference's message.
///
/// `RequestFailed` (`-32803`, LSP 3.17 §"Error Codes") is the code the
/// specification defines for exactly this: a well-formed request the server
/// understood and could not carry out. The message is what a client shows the
/// user, which is why V§8's strings are reproduced verbatim.
fn rename_failed(message: String) -> jsonrpc::Error {
    jsonrpc::Error {
        code: jsonrpc::ErrorCode::ServerError(-32803),
        message: message.into(),
        data: None,
    }
}

/// A `file:` URL as a path, for the `willRenameFiles` payload — whose URIs are
/// plain strings, not [`Url`]s.
fn url_path(uri: Url) -> std::result::Result<PathBuf, ()> {
    uri.to_file_path()
}

/// Identify a document by its path suffix, falling back to the client's
/// `languageId` for URIs we cannot turn into a path.
fn kind_of(uri: &Url, language_id: &str) -> Option<FileKind> {
    uri.to_file_path()
        .ok()
        .and_then(|p| FileKind::from_path(&p))
        .or_else(|| FileKind::from_language_id(language_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::MatchTypeId;

    /// **The exact set, field by field.**
    ///
    /// The `let ServerCapabilities { .. }` below has no rest pattern, so this
    /// does not compile unless every field of the struct is named — which is
    /// what makes it exhaustive rather than merely long. Every one is then
    /// asserted to be either the value this server advertises or `None`.
    ///
    /// That shape is the point. Capability growth is over (Task 12 added the
    /// last of them), and the failure this catches is not a *missing*
    /// capability but an unbacked one: `workspace.workspaceFolders.
    /// changeNotifications` was advertised with no `didChangeWorkspaceFolders`
    /// handler behind it, and an added folder was silently never indexed. A
    /// test that only checked the capabilities it remembered to check could
    /// not have seen that.
    ///
    /// Nothing is ever advertised as `false` or `Some(false)`: Zed reads those
    /// as unsupported, so an unsupported capability is omitted (Z§B).
    #[test]
    fn advertises_exactly_the_capabilities_and_nothing_else() {
        let ServerCapabilities {
            position_encoding,
            text_document_sync,
            selection_range_provider,
            hover_provider,
            completion_provider,
            signature_help_provider,
            definition_provider,
            type_definition_provider,
            implementation_provider,
            references_provider,
            document_highlight_provider,
            document_symbol_provider,
            workspace_symbol_provider,
            code_action_provider,
            code_lens_provider,
            document_formatting_provider,
            document_range_formatting_provider,
            document_on_type_formatting_provider,
            rename_provider,
            document_link_provider,
            color_provider,
            folding_range_provider,
            declaration_provider,
            execute_command_provider,
            workspace,
            call_hierarchy_provider,
            semantic_tokens_provider,
            moniker_provider,
            linked_editing_range_provider,
            inline_value_provider,
            inlay_hint_provider,
            diagnostic_provider,
            experimental,
        } = server_capabilities();

        // --- served ---------------------------------------------------------

        assert!(matches!(
            text_document_sync,
            Some(TextDocumentSyncCapability::Kind(TextDocumentSyncKind::FULL))
        ));
        assert!(matches!(
            hover_provider,
            Some(HoverProviderCapability::Simple(true))
        ));
        assert!(matches!(definition_provider, Some(OneOf::Left(true))));
        assert!(matches!(references_provider, Some(OneOf::Left(true))));
        assert!(matches!(inlay_hint_provider, Some(OneOf::Left(true))));
        assert!(matches!(
            color_provider,
            Some(ColorProviderCapability::Simple(true))
        ));

        match rename_provider {
            Some(OneOf::Right(ref opts)) => assert_eq!(opts.prepare_provider, Some(true)),
            other => panic!("rename must advertise options with prepare_provider: {other:?}"),
        }

        let completion = completion_provider.expect("completion advertised");
        assert_eq!(
            completion.trigger_characters.as_deref(),
            Some(
                COMPLETION_TRIGGERS
                    .iter()
                    .map(|s| s.to_string())
                    .collect::<Vec<_>>()
                    .as_slice()
            )
        );
        assert_eq!(completion.resolve_provider, Some(false));

        let signature = signature_help_provider.expect("signature advertised");
        assert_eq!(
            signature.trigger_characters,
            Some(vec![
                "(".to_string(),
                ",".to_string(),
                "[".to_string(),
                "=".to_string()
            ])
        );
        assert_eq!(signature.retrigger_characters, Some(vec![",".to_string()]));

        // A lens the client can invoke needs `executeCommandProvider` to name
        // the command, since Zed will only execute commands the server
        // advertises (Z§B).
        let lens = code_lens_provider.expect("code lens advertised");
        assert_eq!(
            lens.resolve_provider, None,
            "no resolve step: every lens is complete when it is sent, and Zed \
             reads `Some(false)` as unsupported"
        );
        let commands = execute_command_provider.expect("executeCommand advertised");
        assert_eq!(
            commands.commands,
            vec![features::code_lens::JUMP_TO_MAP_SECTION.to_string()],
            "exactly the commands this server can execute, and no others"
        );

        let tokens = match semantic_tokens_provider {
            Some(SemanticTokensServerCapabilities::SemanticTokensOptions(ref options)) => options,
            other => panic!("semantic tokens must advertise static options: {other:?}"),
        };
        assert_eq!(
            tokens.legend.token_types,
            features::semantic::TOKEN_TYPES.to_vec(),
            "the legend is the reference's 22 types, in its order"
        );
        assert!(tokens.legend.token_modifiers.is_empty());
        assert_eq!(
            tokens.full,
            Some(SemanticTokensFullOptions::Delta { delta: Some(true) }),
            "full and full/delta, both served"
        );
        assert_eq!(
            tokens.range, None,
            "no range provider: the reference has no range-restricted variant"
        );

        // The workspace half, exhaustively too — this is the field whose
        // unbacked `changeNotifications` this test exists to pin.
        let WorkspaceServerCapabilities {
            workspace_folders,
            file_operations,
        } = workspace.expect("workspace capabilities advertised");
        let folders = workspace_folders.expect("workspaceFolders advertised");
        assert_eq!(folders.supported, Some(true));
        assert_eq!(
            folders.change_notifications,
            Some(OneOf::Left(true)),
            "asked for, and answered by `did_change_workspace_folders`"
        );
        let WorkspaceFileOperationsServerCapabilities {
            did_create,
            will_create,
            did_rename,
            will_rename,
            did_delete,
            will_delete,
        } = file_operations.expect("fileOperations advertised");
        assert!(will_rename.is_some(), "the one file operation served");
        assert!(did_create.is_none());
        assert!(will_create.is_none());
        assert!(did_rename.is_none());
        assert!(did_delete.is_none());
        assert!(will_delete.is_none());

        // --- not served, and therefore absent --------------------------------

        assert!(
            position_encoding.is_none(),
            "UTF-16 is the default and the only encoding this server speaks"
        );
        assert!(selection_range_provider.is_none());
        assert!(type_definition_provider.is_none());
        assert!(implementation_provider.is_none());
        assert!(document_highlight_provider.is_none());
        assert!(document_symbol_provider.is_none());
        assert!(workspace_symbol_provider.is_none());
        assert!(code_action_provider.is_none());
        assert!(document_formatting_provider.is_none());
        assert!(document_range_formatting_provider.is_none());
        assert!(document_on_type_formatting_provider.is_none());
        assert!(document_link_provider.is_none());
        assert!(folding_range_provider.is_none());
        assert!(declaration_provider.is_none());
        assert!(call_hierarchy_provider.is_none());
        assert!(moniker_provider.is_none());
        assert!(linked_editing_range_provider.is_none());
        assert!(inline_value_provider.is_none());
        assert!(
            diagnostic_provider.is_none(),
            "diagnostics are pushed, not pulled"
        );
        assert!(experimental.is_none());
    }

    #[test]
    fn will_rename_filter_covers_the_renameable_file_types() {
        let ops = server_capabilities()
            .workspace
            .and_then(|w| w.file_operations)
            .expect("fileOperations advertised");
        let filters = ops.will_rename.expect("willRename advertised").filters;
        assert_eq!(filters.len(), 1);
        assert_eq!(filters[0].scheme.as_deref(), Some("file"));
        assert_eq!(filters[0].pattern.glob, "**/*.{if,synth,mid,ob2}");
        assert_eq!(
            filters[0].pattern.matches,
            Some(FileOperationPatternKind::File)
        );
    }

    #[test]
    fn kind_is_resolved_from_path_then_language_id() {
        let uri = Url::parse("file:///w/engine.rs2").unwrap();
        assert_eq!(kind_of(&uri, "runescript"), Some(FileKind::Rs2));

        // Path wins over a mismatched languageId.
        let uri = Url::parse("file:///w/obj.pack").unwrap();
        assert_eq!(kind_of(&uri, "runescript"), Some(FileKind::Pack));

        // Non-file URI: fall back to the languageId.
        let uri = Url::parse("untitled:Untitled-1").unwrap();
        assert_eq!(kind_of(&uri, "objconfig"), Some(FileKind::Obj));

        let uri = Url::parse("file:///w/README.md").unwrap();
        assert_eq!(kind_of(&uri, "markdown"), None);
    }

    #[test]
    fn watched_files_registration_covers_every_suffix_and_git_head() {
        let roots = vec![PathBuf::from("/w/project"), PathBuf::from("/w/other/")];
        let registration = watched_files_registration(&roots);
        assert_eq!(
            registration.method, "workspace/didChangeWatchedFiles",
            "the registration must name the notification Zed watches for us (Z§B)"
        );
        let options: DidChangeWatchedFilesRegistrationOptions =
            serde_json::from_value(registration.register_options.expect("register options"))
                .expect("registration options round-trip");

        let globs: Vec<String> = options
            .watchers
            .iter()
            .map(|watcher| match &watcher.glob_pattern {
                GlobPattern::String(glob) => glob.clone(),
                other => panic!("Zed applies plain string globs per worktree: {other:?}"),
            })
            .collect();
        assert_eq!(
            globs.len(),
            3,
            "one file-type glob, one HEAD per root: {globs:?}"
        );

        let files = &globs[0];
        for suffix in crate::scan::all_file_types() {
            assert!(
                files.contains(&format!("{suffix},")) || files.contains(&format!("{suffix}}}")),
                "{suffix} missing from {files}"
            );
        }
        assert!(files.starts_with("**/*.{"), "{files}");

        // Absolute, one per root — an unrooted `**/.git/HEAD` could never fire
        // in Zed, whose default `file_scan_exclusions` hide `.git` from the
        // worktree scan that unrooted globs are matched against
        // (`lsp_store.rs:3939-3970`).
        assert_eq!(globs[1], "/w/project/.git/HEAD");
        assert_eq!(
            globs[2], "/w/other/.git/HEAD",
            "a trailing slash is not doubled"
        );
        for glob in &globs[1..] {
            assert!(
                !glob.contains('*'),
                "the HEAD watch must be a plain absolute path: {glob}"
            );
            assert!(
                is_git_head(Path::new(glob)),
                "{glob} must route to a rescan"
            );
        }

        // No workspace folder, no HEAD watcher.
        let registration = watched_files_registration(&[]);
        let options: DidChangeWatchedFilesRegistrationOptions =
            serde_json::from_value(registration.register_options.expect("register options"))
                .expect("registration options round-trip");
        assert_eq!(options.watchers.len(), 1);
    }

    #[test]
    fn git_head_is_recognised_wherever_it_sits() {
        assert!(is_git_head(Path::new("/w/project/.git/HEAD")));
        assert!(is_git_head(Path::new("/w/project/nested/.git/HEAD")));
        assert!(!is_git_head(Path::new("/w/project/.git/index")));
        assert!(!is_git_head(Path::new("/w/project/HEAD")));
    }

    /// A request that arrives while something holds the world's **write**
    /// lock — the workspace scan, a rebuild — must be delayed by exactly that
    /// and then answered. Never starved, never deadlocked.
    ///
    /// `read_world` is what makes that true: the wait happens on a blocking
    /// thread, the read guard is taken and dropped inside the closure, and
    /// nothing is awaited while it is held.
    #[tokio::test]
    async fn a_request_waits_out_a_write_lock_and_is_still_answered() {
        let dir = tempfile::Builder::new()
            .prefix("runescript-lock-")
            .tempdir()
            .expect("tempdir");
        let write = |rel: &str, text: &str| {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            std::fs::write(&path, text).expect("write");
            path
        };
        write(
            "engine.rs2",
            "[command,inv_add](inv $inv, obj $obj, int $count)(int)\n",
        );
        write("script.pack", "0=inv_add\n");
        write(
            "scripts/a.rs2",
            "[proc,a_proc](int $count)(int)\nreturn($count);\n",
        );
        let b_text = "[proc,b_proc](int $n)(int)\nreturn(~a_proc($n));\n";
        let b = write("scripts/b.rs2", b_text);
        let b_uri = Url::from_file_path(&b).expect("absolute");

        let (service, _socket) = tower_lsp::LspService::new(Backend::new);
        let backend = service.inner();
        {
            let mut world = backend.world.write().await;
            world.roots = vec![dir.path().to_path_buf()];
            let roots = world.roots.clone();
            scan::full_scan_roots(&roots, &mut world);
            // What `did_open` does: the buffer, then the active document.
            world.docs.open(b_uri.clone(), b_text.to_string(), 1);
            scan::open_document(&b, &mut world);
        }

        // Stand in for a scan: the write lock, held for 300ms on a blocking
        // thread, exactly as `scan_workspace` holds it.
        let world = Arc::clone(&backend.world);
        let holder = tokio::task::spawn_blocking(move || {
            let _guard = world.blocking_write();
            std::thread::sleep(Duration::from_millis(300));
        });
        tokio::time::sleep(Duration::from_millis(50)).await;

        let started = std::time::Instant::now();
        let hover = backend
            .hover(HoverParams {
                text_document_position_params: TextDocumentPositionParams {
                    text_document: TextDocumentIdentifier { uri: b_uri },
                    position: Position {
                        line: 1,
                        character: 9,
                    },
                },
                work_done_progress_params: WorkDoneProgressParams::default(),
            })
            .await
            .expect("hover must not fail");
        let waited = started.elapsed();

        assert!(hover.is_some(), "the request must be answered, not dropped");
        assert!(
            waited >= Duration::from_millis(150),
            "the request must have queued behind the write lock, waited {waited:?}"
        );
        holder.await.expect("the write-lock holder finished");
    }

    /// The debounce window, through the handler — `getRenameItem`
    /// (`renameProvider.ts:71-86`).
    ///
    /// `did_change` leaves the rebuild 150ms out, so a `prepareRename` sent
    /// straight afterwards reads an active-file cache built from the text
    /// before the edit. The direct call below is that request without the
    /// handler around it, and it fails; the handler's own answer, which
    /// flushes the pending rebuild and asks again, does not.
    #[tokio::test]
    async fn prepare_rename_flushes_the_documents_pending_rebuild() {
        let dir = tempfile::Builder::new()
            .prefix("runescript-debounce-")
            .tempdir()
            .expect("tempdir");
        let write = |rel: &str, text: &str| {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            std::fs::write(&path, text).expect("write");
            path
        };
        write("engine.rs2", "[command,mes](string $text)\n");
        write("script.pack", "0=mes\n");
        write(
            "scripts/a.rs2",
            "[proc,a_proc](int $count)(int)\nreturn($count);\n",
        );
        let b_text = "[proc,b_proc](int $n)(int)\nreturn(~a_proc($n));\n";
        let b = write("scripts/b.rs2", b_text);
        let b_uri = Url::from_file_path(&b).expect("absolute");

        let (service, _socket) = tower_lsp::LspService::new(Backend::new);
        let backend = service.inner();
        {
            let mut world = backend.world.write().await;
            world.roots = vec![dir.path().to_path_buf()];
            let roots = world.roots.clone();
            scan::full_scan_roots(&roots, &mut world);
            world.docs.open(b_uri.clone(), b_text.to_string(), 1);
            scan::open_document(&b, &mut world);
        }

        // The client types a new first line: `a_proc` moves from line 1 to 2.
        let edited = format!("// a new first line\n{b_text}");
        backend
            .did_change(DidChangeTextDocumentParams {
                text_document: VersionedTextDocumentIdentifier {
                    uri: b_uri.clone(),
                    version: 2,
                },
                content_changes: vec![TextDocumentContentChangeEvent {
                    range: None,
                    range_length: None,
                    text: edited.clone(),
                }],
            })
            .await;

        let moved = Position {
            line: 2,
            character: 8,
        };
        assert_eq!(
            features::rename::prepare_rename(&*backend.world.read().await, &b_uri, moved),
            Err("Cannot rename".to_string()),
            "the rebuild is still pending, so the cache has not caught up yet"
        );

        let response = backend
            .prepare_rename(TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri: b_uri },
                position: moved,
            })
            .await
            .expect("prepareRename must not fail")
            .expect("the handler flushes the pending rebuild and finds the identifier");
        assert_eq!(
            response,
            PrepareRenameResponse::RangeWithPlaceholder {
                range: Range {
                    start: moved,
                    end: Position {
                        line: 2,
                        character: 14,
                    },
                },
                placeholder: "a_proc".to_string(),
            }
        );
    }

    /// A debounced rebuild that has **run** is no longer pending.
    ///
    /// Nothing but the task itself retires its entry, and an entry left behind
    /// makes [`Backend::flush_pending_rebuild`] abort-and-repeat a rebuild that
    /// already happened — which every rename does, so one edit to a file used
    /// to cost it a wasted rebuild on every rename for the rest of the
    /// session. The second half of the test is the other side of the guard:
    /// the retirement must never take out a *newer* task's entry.
    #[tokio::test]
    async fn a_finished_debounced_rebuild_stops_being_pending() {
        let dir = tempfile::Builder::new()
            .prefix("runescript-debounce-retire-")
            .tempdir()
            .expect("tempdir");
        let write = |rel: &str, text: &str| {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            std::fs::write(&path, text).expect("write");
            path
        };
        write("engine.rs2", "[command,mes](string $text)\n");
        write("script.pack", "0=mes\n");
        let text = "[proc,a_proc](int $n)(int)\nreturn($n);\n";
        let a = write("scripts/a.rs2", text);
        let uri = Url::from_file_path(&a).expect("absolute");

        let (service, _socket) = tower_lsp::LspService::new(Backend::new);
        let backend = service.inner();
        {
            let mut world = backend.world.write().await;
            world.roots = vec![dir.path().to_path_buf()];
            let roots = world.roots.clone();
            scan::full_scan_roots(&roots, &mut world);
            world.docs.open(uri.clone(), text.to_string(), 1);
            scan::open_document(&a, &mut world);
        }

        let change = |version: i32, text: String| DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier {
                uri: uri.clone(),
                version,
            },
            content_changes: vec![TextDocumentContentChangeEvent {
                range: None,
                range_length: None,
                text,
            }],
        };
        let pending_count = || backend.debounced.lock().expect("lock").len();

        backend
            .did_change(change(2, format!("// one\n{text}")))
            .await;
        assert_eq!(pending_count(), 1, "the rebuild is filed while it waits");

        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(
            pending_count(),
            0,
            "a rebuild that has run must retire its own entry"
        );
        assert!(
            !backend.flush_pending_rebuild(&uri).await,
            "nothing is pending, so there is nothing to flush and repeat"
        );

        // The retirement is generation-guarded, so a fresh edit after it is
        // still pending — a task must never remove the entry that superseded
        // it.
        backend
            .did_change(change(3, format!("// two\n{text}")))
            .await;
        assert_eq!(pending_count(), 1);
        assert!(
            backend.flush_pending_rebuild(&uri).await,
            "the new rebuild is pending and must be flushed"
        );
    }

    /// `workspace.semanticTokens.refreshSupport` gates the refresh, because a
    /// client that never advertised it answers MethodNotFound.
    #[test]
    fn semantic_refresh_is_read_from_the_clients_capabilities() {
        assert!(!semantic_refresh_supported(&InitializeParams::default()));

        let with = |workspace: WorkspaceClientCapabilities| InitializeParams {
            capabilities: ClientCapabilities {
                workspace: Some(workspace),
                ..ClientCapabilities::default()
            },
            ..InitializeParams::default()
        };
        assert!(!semantic_refresh_supported(&with(
            WorkspaceClientCapabilities::default()
        )));
        assert!(!semantic_refresh_supported(&with(
            WorkspaceClientCapabilities {
                semantic_tokens: Some(SemanticTokensWorkspaceClientCapabilities {
                    refresh_support: Some(false),
                }),
                ..WorkspaceClientCapabilities::default()
            }
        )));
        assert!(semantic_refresh_supported(&with(
            WorkspaceClientCapabilities {
                semantic_tokens: Some(SemanticTokensWorkspaceClientCapabilities {
                    refresh_support: Some(true),
                }),
                ..WorkspaceClientCapabilities::default()
            }
        )));
    }

    /// The map half of the debounced `didChange` pipeline — V§13,
    /// `mapManager.ts:126-144, 181-209`.
    ///
    /// An edit to a `.jm2` never reaches `rebuild_file` (nothing matches a map
    /// file); what it drives instead is a section re-parse, and the warnings
    /// that come out of it. The line span the reference reads off the change
    /// event is recovered here from the two texts, because full sync carries
    /// no ranges.
    #[tokio::test]
    async fn a_map_edit_reparses_the_section_and_republishes() {
        let dir = tempfile::Builder::new()
            .prefix("runescript-map-edit-")
            .tempdir()
            .expect("tempdir");
        let write = |rel: &str, text: &str| {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            std::fs::write(&path, text).expect("write");
            path
        };
        write("data/loc.pack", "4=willow_tree\n");
        write("data/willow_tree.loc", "[willow_tree]\nname=Willow tree\n");
        let text = "==== MAP ====\n0 0 0 : h0\n==== LOC ====\n0 10 20 : 123\n";
        let map = write("maps/m50_50.jm2", text);
        let uri = Url::from_file_path(&map).expect("absolute");

        let (service, _socket) = tower_lsp::LspService::new(Backend::new);
        let backend = service.inner();
        let store = {
            let mut world = backend.world.write().await;
            world.roots = vec![dir.path().to_path_buf()];
            let store = features::diagnostics::Diagnostics::install(&mut world);
            let roots = world.roots.clone();
            scan::full_scan_roots(&roots, &mut world);
            world.docs.open(uri.clone(), text.to_string(), 1);
            scan::open_document(&map, &mut world);
            store
        };
        assert_eq!(
            store
                .published_for(&map)
                .iter()
                .map(|d| d.message.clone())
                .collect::<Vec<_>>(),
            vec!["LOC id 123 not found".to_string()],
            "the open parses the map and publishes its warnings"
        );

        // The user fixes the id.
        let edited = text.replace("0 10 20 : 123", "0 10 20 : 4");
        backend
            .did_change(DidChangeTextDocumentParams {
                text_document: VersionedTextDocumentIdentifier {
                    uri: uri.clone(),
                    version: 2,
                },
                content_changes: vec![TextDocumentContentChangeEvent {
                    range: None,
                    range_length: None,
                    text: edited,
                }],
            })
            .await;
        assert_eq!(
            store.published_for(&map).len(),
            1,
            "the re-parse is still 150ms out"
        );

        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(
            store.published_for(&map).is_empty(),
            "the warning is retracted once the section is re-parsed"
        );
        let world = backend.world.read().await;
        let model = world.maps.get(&map).expect("the map model");
        assert_eq!(
            model.entries().map(|entry| entry.id).collect::<Vec<_>>(),
            vec![4]
        );
    }

    /// The root bookkeeping [`did_change_workspace_folders`] does before it
    /// rescans: removals first, additions deduplicated, and a no-op event
    /// recognised as one so it costs nothing.
    #[test]
    fn folder_changes_are_applied_to_the_root_list() {
        let folder = |path: &str| WorkspaceFolder {
            uri: Url::from_file_path(path).expect("absolute"),
            name: path.to_string(),
        };

        let mut roots = vec![PathBuf::from("/w/a")];
        assert!(apply_folder_change(
            &mut roots,
            &WorkspaceFoldersChangeEvent {
                added: vec![folder("/w/b")],
                removed: Vec::new(),
            }
        ));
        assert_eq!(roots, vec![PathBuf::from("/w/a"), PathBuf::from("/w/b")]);

        // Already a root: not added twice, and nothing changed.
        assert!(!apply_folder_change(
            &mut roots,
            &WorkspaceFoldersChangeEvent {
                added: vec![folder("/w/b")],
                removed: Vec::new(),
            }
        ));
        assert_eq!(roots, vec![PathBuf::from("/w/a"), PathBuf::from("/w/b")]);

        // A move: the same path removed and re-added stays exactly once.
        assert!(!apply_folder_change(
            &mut roots,
            &WorkspaceFoldersChangeEvent {
                added: vec![folder("/w/b")],
                removed: vec![folder("/w/b")],
            }
        ));
        assert_eq!(roots, vec![PathBuf::from("/w/a"), PathBuf::from("/w/b")]);

        assert!(apply_folder_change(
            &mut roots,
            &WorkspaceFoldersChangeEvent {
                added: Vec::new(),
                removed: vec![folder("/w/a")],
            }
        ));
        assert_eq!(roots, vec![PathBuf::from("/w/b")]);

        assert!(!apply_folder_change(
            &mut roots,
            &WorkspaceFoldersChangeEvent::default()
        ));
    }

    /// Adding a workspace folder indexes it; removing it un-indexes it.
    ///
    /// This is the whole of finding 1: the capability was advertised, Zed
    /// sends the notification because of it, and there was no handler — so the
    /// added folder's declarations never entered the caches and its files
    /// never passed [`World::features_enabled`]. Both halves are asserted
    /// here, and the removal half also asserts that the *first* folder's index
    /// survives, which a naive per-root scan would have destroyed.
    #[tokio::test]
    async fn adding_and_removing_a_workspace_folder_reindexes() {
        let make = |prefix: &str| {
            tempfile::Builder::new()
                .prefix(prefix)
                .tempdir()
                .expect("tempdir")
        };
        let write = |dir: &Path, rel: &str, text: &str| {
            let path = dir.join(rel);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            std::fs::write(&path, text).expect("write");
            path
        };

        // The first folder is a complete project on its own.
        let first = make("runescript-folder-a-");
        write(first.path(), "engine.rs2", "[command,mes](string $text)\n");
        write(first.path(), "script.pack", "0=mes\n");
        write(
            first.path(),
            "scripts/a.rs2",
            "[proc,a_proc](int $n)(int)\nreturn($n);\n",
        );

        // The second is added later, and carries its own declaration.
        let second = make("runescript-folder-b-");
        let b = write(
            second.path(),
            "scripts/b.rs2",
            "[proc,b_proc](int $n)(int)\nreturn(~a_proc($n));\n",
        );

        let (service, socket) = tower_lsp::LspService::new(Backend::new);
        // The handler logs and publishes, and tower-lsp's client channel holds
        // one message with nothing draining it here. Dropping the socket makes
        // those sends fail fast (tower-lsp swallows the error) instead of
        // blocking the handler forever; what goes out on the wire is the e2e
        // test's job.
        drop(socket);
        let backend = service.inner();
        {
            let mut world = backend.world.write().await;
            world.roots = vec![first.path().to_path_buf()];
            features::diagnostics::Diagnostics::install(&mut world);
            let roots = world.roots.clone();
            scan::full_scan_roots(&roots, &mut world);
        }
        {
            let world = backend.world.read().await;
            assert!(
                world
                    .caches
                    .identifiers
                    .get("a_proc", MatchTypeId::Proc)
                    .is_some(),
                "the initial folder is indexed"
            );
            assert!(
                world
                    .caches
                    .identifiers
                    .get("b_proc", MatchTypeId::Proc)
                    .is_none(),
                "the folder that has not been added yet is not"
            );
            assert!(
                !world.features_enabled(&b),
                "and its files are outside every workspace folder, so gated off"
            );
        }

        let folder = |dir: &Path| WorkspaceFolder {
            uri: Url::from_file_path(dir).expect("absolute"),
            name: dir.display().to_string(),
        };
        backend
            .did_change_workspace_folders(DidChangeWorkspaceFoldersParams {
                event: WorkspaceFoldersChangeEvent {
                    added: vec![folder(second.path())],
                    removed: Vec::new(),
                },
            })
            .await;
        {
            let world = backend.world.read().await;
            assert_eq!(world.roots.len(), 2, "the added folder is a root");
            assert!(
                world
                    .caches
                    .identifiers
                    .get("b_proc", MatchTypeId::Proc)
                    .is_some(),
                "the added folder's declarations are indexed"
            );
            assert!(
                world
                    .caches
                    .identifiers
                    .get("a_proc", MatchTypeId::Proc)
                    .is_some(),
                "and the folder that was already there is still indexed"
            );
            assert!(
                world.features_enabled(&b),
                "the added folder's files now pass the workspace gate"
            );
            // The cross-folder reference resolved, which is the thing a
            // per-root scan could not have produced.
            let a_proc = world
                .caches
                .identifiers
                .get("a_proc", MatchTypeId::Proc)
                .expect("a_proc");
            assert!(
                a_proc.references.contains_key(&b),
                "the added folder's reference reached the first folder's proc: {:?}",
                a_proc.references
            );
        }

        backend
            .did_change_workspace_folders(DidChangeWorkspaceFoldersParams {
                event: WorkspaceFoldersChangeEvent {
                    added: Vec::new(),
                    removed: vec![folder(second.path())],
                },
            })
            .await;
        {
            let world = backend.world.read().await;
            assert_eq!(world.roots, vec![first.path().to_path_buf()]);
            assert!(
                world
                    .caches
                    .identifiers
                    .get("b_proc", MatchTypeId::Proc)
                    .is_none(),
                "the removed folder's declarations are gone"
            );
            assert!(
                !world.features_enabled(&b),
                "and its files are gated off again"
            );
            assert!(
                world
                    .caches
                    .identifiers
                    .get("a_proc", MatchTypeId::Proc)
                    .is_some(),
                "the remaining folder survives the removal"
            );
        }
    }

    #[test]
    fn workspace_roots_prefer_folders_then_root_uri() {
        let folder = Url::parse("file:///w/project").unwrap();
        let params = InitializeParams {
            workspace_folders: Some(vec![WorkspaceFolder {
                uri: folder.clone(),
                name: "project".to_string(),
            }]),
            ..InitializeParams::default()
        };
        assert_eq!(
            workspace_roots(&params),
            vec![folder.to_file_path().unwrap()]
        );

        #[allow(deprecated)]
        let params = InitializeParams {
            root_uri: Some(folder.clone()),
            ..InitializeParams::default()
        };
        assert_eq!(
            workspace_roots(&params),
            vec![folder.to_file_path().unwrap()]
        );

        assert!(workspace_roots(&InitializeParams::default()).is_empty());
    }

    // ----------------------------------------------------------------------
    // request-driven activation — the LSP focus gap
    // ----------------------------------------------------------------------

    const TABS_ENGINE_RS2: &str = "[command,mes](string $text)\n";

    /// The proc both tabs call, so a request in either of them has something
    /// to resolve to.
    const SHARED_RS2: &str = "\
// desc: Does a thing
[proc,shared_proc](int $n)(int)
return($n);
";
    /// The `mes` call is what gives this file a semantic token: COMMAND is one
    /// of the few match types the reference's legend maps to `function`.
    const TAB_A_RS2: &str = "\
[proc,a_proc](int $count)(int)
mes(\"hi\"); return(~shared_proc($count));
";
    const TAB_B_RS2: &str = "\
[proc,b_proc](int $n)(int)
return(~shared_proc($n));
";

    /// A scanned server with two script tabs open — `scripts/a.rs2` first and
    /// `scripts/b.rs2` second, so `b` is the document the client last named
    /// and `a` is the tab the user comes *back* to.
    struct Tabs {
        dir: tempfile::TempDir,
        service: tower_lsp::LspService<Backend>,
    }

    impl Tabs {
        async fn open() -> Tabs {
            let dir = tempfile::Builder::new()
                .prefix("runescript-tabs-")
                .tempdir()
                .expect("tempdir");
            let write = |rel: &str, text: &str| {
                let path = dir.path().join(rel);
                std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
                std::fs::write(&path, text).expect("write");
            };
            write("engine.rs2", TABS_ENGINE_RS2);
            write("script.pack", "0=mes\n");
            write("scripts/shared.rs2", SHARED_RS2);
            write("scripts/a.rs2", TAB_A_RS2);
            write("scripts/b.rs2", TAB_B_RS2);
            write("maps/m50_50.jm2", "==== MAP ====\n0 0 0 : h0\n");

            let (service, socket) = tower_lsp::LspService::new(Backend::new);
            // Nothing drains tower-lsp's client channel here, and every open
            // publishes diagnostics; dropping the socket makes those sends
            // fail fast instead of wedging the handler.
            drop(socket);
            {
                let mut world = service.inner().world.write().await;
                world.roots = vec![dir.path().to_path_buf()];
                features::diagnostics::Diagnostics::install(&mut world);
                let roots = world.roots.clone();
                scan::full_scan_roots(&roots, &mut world);
            }
            let tabs = Tabs { dir, service };
            tabs.did_open("scripts/a.rs2", TAB_A_RS2, "runescript")
                .await;
            tabs.did_open("scripts/b.rs2", TAB_B_RS2, "runescript")
                .await;
            tabs
        }

        fn backend(&self) -> &Backend {
            self.service.inner()
        }

        fn path(&self, rel: &str) -> PathBuf {
            self.dir.path().join(rel)
        }

        fn url(&self, rel: &str) -> Url {
            Url::from_file_path(self.path(rel)).expect("absolute")
        }

        async fn did_open(&self, rel: &str, text: &str, language_id: &str) {
            self.backend()
                .did_open(DidOpenTextDocumentParams {
                    text_document: TextDocumentItem {
                        uri: self.url(rel),
                        language_id: language_id.to_string(),
                        version: 1,
                        text: text.to_string(),
                    },
                })
                .await;
        }

        async fn active_document(&self) -> Option<PathBuf> {
            self.backend().world.read().await.active_document.clone()
        }

        async fn hover_at(&self, rel: &str, at: Position) -> Option<Hover> {
            self.backend()
                .hover(HoverParams {
                    text_document_position_params: TextDocumentPositionParams {
                        text_document: TextDocumentIdentifier { uri: self.url(rel) },
                        position: at,
                    },
                    work_done_progress_params: WorkDoneProgressParams::default(),
                })
                .await
                .expect("hover must not fail")
        }

        async fn completion_labels(
            &self,
            rel: &str,
            at: Position,
            trigger: &str,
        ) -> Option<Vec<String>> {
            let response = self
                .backend()
                .completion(CompletionParams {
                    text_document_position: TextDocumentPositionParams {
                        text_document: TextDocumentIdentifier { uri: self.url(rel) },
                        position: at,
                    },
                    work_done_progress_params: WorkDoneProgressParams::default(),
                    partial_result_params: PartialResultParams::default(),
                    context: Some(CompletionContext {
                        trigger_kind: CompletionTriggerKind::TRIGGER_CHARACTER,
                        trigger_character: Some(trigger.to_string()),
                    }),
                })
                .await
                .expect("completion must not fail")?;
            let items = match response {
                CompletionResponse::Array(items) => items,
                CompletionResponse::List(list) => list.items,
            };
            Some(items.into_iter().map(|item| item.label).collect())
        }
    }

    /// The UTF-16 position of `needle` on `line`, as a client computes it.
    fn utf16_position(text: &str, line: u32, needle: &str) -> Position {
        let line_text = text.lines().nth(line as usize).expect("line exists");
        let byte = line_text.find(needle).expect("needle on that line");
        Position {
            line,
            character: line_text[..byte].encode_utf16().count() as u32,
        }
    }

    /// The UTF-16 position just *after* `needle` — where the cursor sits once
    /// the user has typed it.
    fn utf16_position_after(text: &str, line: u32, needle: &str) -> Position {
        let line_text = text.lines().nth(line as usize).expect("line exists");
        let byte = line_text.find(needle).expect("needle on that line") + needle.len();
        Position {
            line,
            character: line_text[..byte].encode_utf16().count() as u32,
        }
    }

    fn hover_markdown(hover: &Hover) -> String {
        match &hover.contents {
            HoverContents::Markup(markup) => markup.value.clone(),
            other => panic!("hover must be markdown: {other:?}"),
        }
    }

    /// **The focus gap, and the whole of this fix.**
    ///
    /// LSP has no `onDidChangeActiveTextEditor`, so the single active-file
    /// cache only ever re-pointed on `didOpen`/`didChange`/`didClose`. Return
    /// to an already-open tab and every position-based feature in it was dead
    /// — correctly so at the cache layer, which refuses another file's data —
    /// until the user typed in it or closed and reopened it.
    ///
    /// The file a request names *is* the file the user is interacting with, so
    /// the request activates it before it is served.
    #[tokio::test]
    async fn a_request_activates_the_file_it_names() {
        let tabs = Tabs::open().await;
        assert_eq!(
            tabs.active_document().await,
            Some(tabs.path("scripts/b.rs2")),
            "b.rs2 was opened last, so a.rs2 is the tab being returned to"
        );

        // Hover — the user's exact scenario.
        let at = utf16_position(TAB_A_RS2, 1, "shared_proc");
        let hover = tabs
            .hover_at("scripts/a.rs2", at)
            .await
            .expect("hover in the file the request names");
        let markdown = hover_markdown(&hover);
        assert!(
            markdown.contains("**PROC**\u{2002}shared_proc"),
            "{markdown}"
        );
        assert_eq!(
            tabs.active_document().await,
            Some(tabs.path("scripts/a.rs2")),
            "the request made its own file the active one"
        );

        // Go-to-definition resolves from the same position.
        let definition = tabs
            .backend()
            .goto_definition(GotoDefinitionParams {
                text_document_position_params: TextDocumentPositionParams {
                    text_document: TextDocumentIdentifier {
                        uri: tabs.url("scripts/a.rs2"),
                    },
                    position: at,
                },
                work_done_progress_params: WorkDoneProgressParams::default(),
                partial_result_params: PartialResultParams::default(),
            })
            .await
            .expect("definition must not fail")
            .expect("shared_proc has a declaration");
        match definition {
            GotoDefinitionResponse::Scalar(location) => {
                assert_eq!(location.uri, tabs.url("scripts/shared.rs2"));
            }
            other => panic!("definition must be a single location: {other:?}"),
        }

        // And references, whose match also comes out of the active cache.
        let references = tabs
            .backend()
            .references(ReferenceParams {
                text_document_position: TextDocumentPositionParams {
                    text_document: TextDocumentIdentifier {
                        uri: tabs.url("scripts/a.rs2"),
                    },
                    position: at,
                },
                work_done_progress_params: WorkDoneProgressParams::default(),
                partial_result_params: PartialResultParams::default(),
                context: ReferenceContext {
                    include_declaration: false,
                },
            })
            .await
            .expect("references must not fail")
            .unwrap_or_default();
        assert!(
            references
                .iter()
                .any(|l| l.uri == tabs.url("scripts/a.rs2")),
            "the reference in the file the request named: {references:?}"
        );

        // Completion. `~` reads the PROC trie and never needed the active
        // cache, so it is the control; `$` reads the file's own block scope
        // out of it, so it is the one that was dead.
        let tilde = tabs
            .completion_labels(
                "scripts/a.rs2",
                utf16_position_after(TAB_A_RS2, 1, "~"),
                "~",
            )
            .await
            .unwrap_or_default();
        assert!(
            tilde.contains(&"shared_proc".to_string()),
            "`~` offers the PROC trie: {tilde:?}"
        );
        let dollar = tabs
            .completion_labels(
                "scripts/a.rs2",
                utf16_position_after(TAB_A_RS2, 1, "$"),
                "$",
            )
            .await
            .unwrap_or_default();
        assert!(
            dollar.contains(&"count".to_string()),
            "`$` offers this file's own locals: {dollar:?}"
        );
    }

    /// The close variant: `didClose` leaves *no* active document at all
    /// (there is no notification saying which tab the user moved to), so every
    /// other open file was dead until it was touched.
    #[tokio::test]
    async fn a_request_activates_a_file_when_nothing_is_active() {
        let tabs = Tabs::open().await;
        tabs.backend()
            .did_close(DidCloseTextDocumentParams {
                text_document: TextDocumentIdentifier {
                    uri: tabs.url("scripts/b.rs2"),
                },
            })
            .await;
        assert_eq!(
            tabs.active_document().await,
            None,
            "a close names no successor"
        );

        let hover = tabs
            .hover_at("scripts/a.rs2", utf16_position(TAB_A_RS2, 1, "shared_proc"))
            .await
            .expect("the remaining open document must still answer");
        assert!(
            hover_markdown(&hover).contains("**PROC**\u{2002}shared_proc"),
            "{hover:?}"
        );
        assert_eq!(
            tabs.active_document().await,
            Some(tabs.path("scripts/a.rs2"))
        );
    }

    /// Semantic tokens are whole-file, so the guard costs the *entire*
    /// highlighting of the tab the user returned to, not one position.
    #[tokio::test]
    async fn semantic_tokens_activate_the_file_they_name() {
        let tabs = Tabs::open().await;
        let full = tabs
            .backend()
            .semantic_tokens_full(SemanticTokensParams {
                work_done_progress_params: WorkDoneProgressParams::default(),
                partial_result_params: PartialResultParams::default(),
                text_document: TextDocumentIdentifier {
                    uri: tabs.url("scripts/a.rs2"),
                },
            })
            .await
            .expect("semantic tokens must not fail")
            .expect("a result");
        let tokens = match full {
            SemanticTokensResult::Tokens(tokens) => tokens,
            other => panic!("full must answer with tokens: {other:?}"),
        };
        assert!(
            !tokens.data.is_empty(),
            "the file the request names must be tokenized"
        );

        // The delta half is served from the same cache and takes the same
        // activation; an unknown previous id falls back to the full response.
        let tabs = Tabs::open().await;
        let delta = tabs
            .backend()
            .semantic_tokens_full_delta(SemanticTokensDeltaParams {
                work_done_progress_params: WorkDoneProgressParams::default(),
                partial_result_params: PartialResultParams::default(),
                text_document: TextDocumentIdentifier {
                    uri: tabs.url("scripts/a.rs2"),
                },
                previous_result_id: "not-a-result-id".to_string(),
            })
            .await
            .expect("semantic tokens delta must not fail")
            .expect("a result");
        match delta {
            SemanticTokensFullDeltaResult::Tokens(tokens) => {
                assert!(!tokens.data.is_empty(), "the fallback full response");
            }
            other => panic!("an unknown previous id falls back to full: {other:?}"),
        }
    }

    /// Activation is for files this server actually indexes and the client
    /// actually has open. Everything else — a document that was never opened,
    /// an unmonitored suffix, a `.jm2` (whose features never read the active
    /// cache) — must leave the active document exactly where it was.
    #[tokio::test]
    async fn activation_leaves_unmonitored_and_unopened_files_alone() {
        let tabs = Tabs::open().await;
        let b = Some(tabs.path("scripts/b.rs2"));

        // Never opened: the features refuse it anyway (no buffer), and it must
        // not steal the active document from the tab that has one.
        tabs.hover_at(
            "scripts/shared.rs2",
            Position {
                line: 1,
                character: 7,
            },
        )
        .await;
        assert_eq!(tabs.active_document().await, b, "an unopened file");

        // A `.jm2` is not monitored, and its hover/definition branch reads the
        // map model rather than the active cache.
        tabs.did_open("maps/m50_50.jm2", "==== MAP ====\n0 0 0 : h0\n", "jm2")
            .await;
        // The open itself makes the map active — that is `did_open`'s job, not
        // activation's — so put a script back in front before asking.
        tabs.hover_at(
            "scripts/b.rs2",
            Position {
                line: 0,
                character: 7,
            },
        )
        .await;
        assert_eq!(tabs.active_document().await, b);
        tabs.hover_at(
            "maps/m50_50.jm2",
            Position {
                line: 1,
                character: 0,
            },
        )
        .await;
        assert_eq!(
            tabs.active_document().await,
            b,
            "a map request must not re-point the active document"
        );
    }
}
