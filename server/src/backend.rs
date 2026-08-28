//! The `tower-lsp` server implementation.
//!
//! Task 1 wires up lifecycle + text synchronisation only; the feature handlers
//! land in later tasks. Capabilities are advertised **statically** here because
//! Zed does not handle dynamic registration for several of the methods we need
//! (Z§B), and are never advertised as `false` — Zed treats `Some(false)` /
//! `OneOf::Left(false)` as unsupported, so an unsupported capability is simply
//! omitted.

use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::RwLock;
use tower_lsp::jsonrpc::Result;
use tower_lsp::lsp_types::*;
use tower_lsp::{Client, LanguageServer};

use crate::config::Settings;
use crate::filetype::FileKind;
use crate::text::DocumentStore;
use crate::{SERVER_NAME, SERVER_VERSION};

/// Completion trigger characters: the union of the reference's runescript
/// triggers (`$ ^ % ~ @ \` > , [ (` and space) and its config triggers
/// (`= , \` >`). Routing per file kind happens server-side.
pub const COMPLETION_TRIGGERS: &[&str] = &[
    "$", "^", "%", "~", "@", "`", ">", ",", "[", "(", " ", "=",
];

/// Signature-help triggers: runescript `( , [` plus config `= ,`.
pub const SIGNATURE_TRIGGERS: &[&str] = &["(", ",", "[", "="];

/// Retrigger characters for signature help.
pub const SIGNATURE_RETRIGGERS: &[&str] = &[","];

/// The file suffixes whose renames we want to hear about, so we can rewrite
/// references to them (design spec, `willRenameFiles`).
pub const WILL_RENAME_GLOB: &str = "**/*.{if,synth,mid,ob2}";

/// Shared server state.
pub struct Backend {
    pub client: Client,
    pub documents: Arc<RwLock<DocumentStore>>,
    pub settings: Arc<RwLock<Settings>>,
    pub workspace_roots: Arc<RwLock<Vec<PathBuf>>>,
}

impl Backend {
    pub fn new(client: Client) -> Backend {
        Backend {
            client,
            documents: Arc::new(RwLock::new(DocumentStore::new())),
            settings: Arc::new(RwLock::new(Settings::default())),
            workspace_roots: Arc::new(RwLock::new(Vec::new())),
        }
    }

    /// The settings currently in force.
    pub async fn settings(&self) -> Settings {
        *self.settings.read().await
    }

    /// The first workspace root, if the client gave us one.
    pub async fn primary_root(&self) -> Option<PathBuf> {
        self.workspace_roots.read().await.first().cloned()
    }
}

/// Everything this server tells the client it can do.
///
/// Deliberately absent (later tasks add them, and advertising a capability we
/// cannot yet serve is worse than staying quiet): `semanticTokensProvider`
/// (needs the Task 12 legend), `codeLensProvider`, `executeCommandProvider`.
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

#[tower_lsp::async_trait]
impl LanguageServer for Backend {
    async fn initialize(&self, params: InitializeParams) -> Result<InitializeResult> {
        *self.settings.write().await =
            Settings::from_value(params.initialization_options.as_ref());
        *self.workspace_roots.write().await = workspace_roots(&params);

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
    }

    async fn shutdown(&self) -> Result<()> {
        Ok(())
    }

    async fn did_open(&self, params: DidOpenTextDocumentParams) {
        let doc = params.text_document;
        self.documents
            .write()
            .await
            .open(doc.uri.clone(), doc.text, doc.version);

        if kind_of(&doc.uri, &doc.language_id).is_none() {
            self.client
                .log_message(
                    MessageType::LOG,
                    format!("ignoring unrecognised document kind: {}", doc.uri),
                )
                .await;
        }
    }

    async fn did_change(&self, params: DidChangeTextDocumentParams) {
        // Full sync: the last change carries the whole document.
        let Some(change) = params.content_changes.into_iter().next_back() else {
            return;
        };
        self.documents.write().await.change(
            &params.text_document.uri,
            change.text,
            params.text_document.version,
        );
    }

    async fn did_close(&self, params: DidCloseTextDocumentParams) {
        self.documents
            .write()
            .await
            .close(&params.text_document.uri);
    }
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

    #[test]
    fn advertises_exactly_the_task_1_capabilities() {
        let caps = server_capabilities();

        assert!(matches!(
            caps.text_document_sync,
            Some(TextDocumentSyncCapability::Kind(TextDocumentSyncKind::FULL))
        ));
        assert!(matches!(
            caps.hover_provider,
            Some(HoverProviderCapability::Simple(true))
        ));
        assert!(matches!(caps.definition_provider, Some(OneOf::Left(true))));
        assert!(matches!(caps.references_provider, Some(OneOf::Left(true))));
        assert!(matches!(caps.inlay_hint_provider, Some(OneOf::Left(true))));
        assert!(matches!(
            caps.color_provider,
            Some(ColorProviderCapability::Simple(true))
        ));

        match caps.rename_provider {
            Some(OneOf::Right(ref opts)) => assert_eq!(opts.prepare_provider, Some(true)),
            other => panic!("rename must advertise options with prepare_provider: {other:?}"),
        }

        let completion = caps.completion_provider.expect("completion advertised");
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

        let signature = caps.signature_help_provider.expect("signature advertised");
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

        // Not yet implemented — must stay unadvertised.
        assert!(caps.semantic_tokens_provider.is_none());
        assert!(caps.code_lens_provider.is_none());
        assert!(caps.execute_command_provider.is_none());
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
    fn workspace_roots_prefer_folders_then_root_uri() {
        let folder = Url::parse("file:///w/project").unwrap();
        let params = InitializeParams {
            workspace_folders: Some(vec![WorkspaceFolder {
                uri: folder.clone(),
                name: "project".to_string(),
            }]),
            ..InitializeParams::default()
        };
        assert_eq!(workspace_roots(&params), vec![folder.to_file_path().unwrap()]);

        #[allow(deprecated)]
        let params = InitializeParams {
            root_uri: Some(folder.clone()),
            ..InitializeParams::default()
        };
        assert_eq!(workspace_roots(&params), vec![folder.to_file_path().unwrap()]);

        assert!(workspace_roots(&InitializeParams::default()).is_empty());
    }
}
