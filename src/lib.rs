//! The Zed extension entry point.
//!
//! Zed exposes hover, completion, definitions and friends to extensions only
//! through the Language Server Protocol, so everything smart this extension
//! does is done by `runescript-language-server` (the `server/` crate). All this
//! wasm component has to do is find or install that binary and tell Zed how to
//! run it.
//!
//! Resolution order, in full:
//!
//! 1. `lsp.runescript-language-server.binary.path` from the user's Zed
//!    settings, if set — an explicit override always wins and is never
//!    second-guessed.
//! 2. The in-memory path resolved earlier in this session, if it still points
//!    at a file (the extension is re-instantiated rarely, but a downloaded
//!    binary can be garbage-collected underneath us).
//! 3. `runescript-language-server` on `$PATH`, via the user's shell
//!    environment. This is the path a developer gets from
//!    `cargo install --path server`.
//! 4. Otherwise, download the matching asset from the latest GitHub release.
//!
//! Every filesystem path below is relative to the extension's work directory,
//! which is the wasm sandbox's preopened `.` and the only place writes are
//! permitted.

use std::fs;

use zed_extension_api::{
    self as zed, settings::CommandSettings, settings::LspSettings, Architecture,
    DownloadedFileType, GithubReleaseOptions, LanguageServerId, Os, Result,
};

/// The language server id.
///
/// This is simultaneously the `[language_servers.…]` table key in
/// `extension.toml`, the [`LanguageServerId`] Zed hands back, the
/// `lsp.…` key users write settings under, and the binary's own name.
const SERVER_ID: &str = "runescript-language-server";

/// The repository whose releases carry prebuilt server binaries.
const RELEASE_REPO: &str = "zsrv/zed-runescript";

struct RuneScriptExtension {
    /// Resolved once per extension instance; re-validated before reuse.
    cached_binary_path: Option<String>,
}

impl RuneScriptExtension {
    fn language_server_binary_path(
        &mut self,
        language_server_id: &LanguageServerId,
        worktree: &zed::Worktree,
        binary_settings: Option<&CommandSettings>,
    ) -> Result<String> {
        // (1) Explicit override.
        if let Some(path) = binary_settings.and_then(|settings| settings.path.clone()) {
            return Ok(path);
        }

        // (2) What we resolved earlier, if it is still there.
        if let Some(path) = &self.cached_binary_path {
            if fs::metadata(path).is_ok_and(|stat| stat.is_file()) {
                return Ok(path.clone());
            }
        }

        // (3) $PATH, through the user's shell environment.
        if let Some(path) = worktree.which(SERVER_ID) {
            self.cached_binary_path = Some(path.clone());
            return Ok(path);
        }

        // (4) The latest GitHub release.
        zed::set_language_server_installation_status(
            language_server_id,
            &zed::LanguageServerInstallationStatus::CheckingForUpdate,
        );

        let release = zed::latest_github_release(
            RELEASE_REPO,
            GithubReleaseOptions {
                require_assets: true,
                pre_release: false,
            },
        )?;

        let (os, arch) = zed::current_platform();
        let arch = match arch {
            Architecture::Aarch64 => "aarch64",
            Architecture::X8664 => "x86_64",
            Architecture::X86 => {
                return Err(format!(
                    "{SERVER_ID} is not built for 32-bit x86; \
                     build it from source and set lsp.{SERVER_ID}.binary.path"
                ));
            }
        };
        // `{arch}-{os}` mirrors the Rust target triple the release workflow
        // builds each asset on.
        let (os_name, exe_suffix) = match os {
            Os::Mac => ("apple-darwin", ""),
            Os::Linux => ("unknown-linux-gnu", ""),
            Os::Windows => ("pc-windows-msvc", ".exe"),
        };
        let asset_name = format!("{SERVER_ID}-{arch}-{os_name}{exe_suffix}");

        let asset = release
            .assets
            .iter()
            .find(|asset| asset.name == asset_name)
            .ok_or_else(|| {
                format!(
                    "no asset named {asset_name} in {RELEASE_REPO} release {}",
                    release.version
                )
            })?;

        let version_dir = format!("{SERVER_ID}-{}", release.version);
        let binary_path = format!("{version_dir}/bin/{SERVER_ID}{exe_suffix}");

        if !fs::metadata(&binary_path).is_ok_and(|stat| stat.is_file()) {
            zed::set_language_server_installation_status(
                language_server_id,
                &zed::LanguageServerInstallationStatus::Downloading,
            );

            let bin_dir = format!("{version_dir}/bin");
            fs::create_dir_all(&bin_dir)
                .map_err(|err| format!("failed to create directory '{bin_dir}': {err}"))?;

            // The assets are bare executables, not archives, so `file_path` is
            // the output file rather than a directory to extract into.
            zed::download_file(
                &asset.download_url,
                &binary_path,
                DownloadedFileType::Uncompressed,
            )
            .map_err(|err| format!("failed to download {asset_name}: {err}"))?;
            zed::make_file_executable(&binary_path)?;

            // Drop every other entry in the work directory, which is exactly
            // the previously installed versions.
            let entries = fs::read_dir(".")
                .map_err(|err| format!("failed to list the work directory: {err}"))?;
            for entry in entries {
                let entry =
                    entry.map_err(|err| format!("failed to read a directory entry: {err}"))?;
                if entry.file_name().to_str() != Some(&version_dir) {
                    fs::remove_dir_all(entry.path()).ok();
                }
            }
        }

        self.cached_binary_path = Some(binary_path.clone());
        Ok(binary_path)
    }
}

impl zed::Extension for RuneScriptExtension {
    fn new() -> Self {
        Self {
            cached_binary_path: None,
        }
    }

    fn language_server_command(
        &mut self,
        language_server_id: &LanguageServerId,
        worktree: &zed::Worktree,
    ) -> Result<zed::Command> {
        let binary_settings = LspSettings::for_worktree(SERVER_ID, worktree)
            .ok()
            .and_then(|lsp_settings| lsp_settings.binary);

        let args = binary_settings
            .as_ref()
            .and_then(|settings| settings.arguments.clone())
            .unwrap_or_default();

        // The server shells out to nothing, but it does read the environment
        // for logging; more importantly a `binary.path` pointing at a wrapper
        // script needs a usable environment.
        let mut env = worktree.shell_env();
        if let Some(extra) = binary_settings
            .as_ref()
            .and_then(|settings| settings.env.clone())
        {
            env.extend(extra);
        }

        let command = self.language_server_binary_path(
            language_server_id,
            worktree,
            binary_settings.as_ref(),
        );
        let command = match command {
            Ok(command) => command,
            Err(err) => {
                zed::set_language_server_installation_status(
                    language_server_id,
                    &zed::LanguageServerInstallationStatus::Failed(err.clone()),
                );
                return Err(err);
            }
        };

        zed::set_language_server_installation_status(
            language_server_id,
            &zed::LanguageServerInstallationStatus::None,
        );

        Ok(zed::Command { command, args, env })
    }
}

zed::register_extension!(RuneScriptExtension);
