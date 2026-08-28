//! The project-files cache — `src/cache/projectFilesCache.ts`.
//!
//! A set of *basenames* (not paths) of every file that names a project
//! resource. Two consumers: feature gating (`{type}.pack` exists?) and the
//! unknown-file diagnostic.

use std::collections::BTreeSet;
use std::path::Path;

use crate::matching::FileInfo;
use crate::tokenizer::ExceptionTrie;
use crate::types::all_match_types;

/// The reference's `findFiles` exclude glob — `projectFilesCache.ts:16`.
pub const EXCLUDED_DIRS: [&str; 4] = ["node_modules", "out", "dist", "build"];

/// The suffixes walked — `projectFilesCache.ts:14`: `pack`, `rs2`, `ob2` plus
/// every file-named type's own suffix.
///
/// These are raw suffix strings, not [`crate::filetype::FileKind`]s: `synth`
/// and `mid` name asset files the server never opens, and `ob2` is a model.
pub fn monitored_suffixes() -> Vec<&'static str> {
    let mut suffixes: BTreeSet<&'static str> = ["pack", "rs2", "ob2"].into_iter().collect();
    suffixes.extend(exception_word_suffixes());
    suffixes.into_iter().collect()
}

/// `getFileTypesToCheckNames` — `projectFilesCache.ts:43-48`: the first file
/// type of every match type whose post-processor is `fileNamePostProcessor`.
///
/// Note what is *not* here: `MODEL` is reference-only and file-named, but has
/// no post-processor (`matchType.ts:171-174`), so `.ob2` names never become
/// word exceptions even though `.ob2` files are tracked.
pub fn exception_word_suffixes() -> Vec<&'static str> {
    let mut suffixes: BTreeSet<&'static str> = BTreeSet::new();
    for match_type in all_match_types() {
        if match_type.file_name_post() {
            if let Some(suffix) = match_type.file_types.first() {
                suffixes.insert(suffix);
            }
        }
    }
    suffixes.into_iter().collect()
}

/// `filesInDataSrc` — `projectFilesCache.ts:9`.
#[derive(Debug, Default)]
pub struct ProjectFiles {
    files: BTreeSet<String>,
}

impl ProjectFiles {
    pub fn new() -> ProjectFiles {
        ProjectFiles::default()
    }

    /// `rebuild` — `projectFilesCache.ts:11-24`.
    ///
    /// Walks `root`, collecting the basenames of every monitored file and
    /// feeding the file-named ones to the word-exception trie. I/O errors on
    /// individual directories are skipped, matching `findFiles`' silence.
    pub fn rebuild(&mut self, root: &Path, exceptions: &mut ExceptionTrie) {
        self.files.clear();
        self.add_tree(root, exceptions);
    }

    /// [`ProjectFiles::rebuild`] without the clear, so a multi-root workspace
    /// can accumulate every folder's files into one set — which is what
    /// `workspace.findFiles` does across workspace folders.
    pub fn add_tree(&mut self, root: &Path, exceptions: &mut ExceptionTrie) {
        let monitored = monitored_suffixes();
        let exception_types = exception_word_suffixes();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(file_type) = entry.file_type() else {
                    continue;
                };
                if file_type.is_dir() {
                    let excluded = path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| EXCLUDED_DIRS.contains(&name));
                    if !excluded {
                        stack.push(path);
                    }
                    continue;
                }
                let matched = path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| monitored.contains(&ext));
                if !matched {
                    continue;
                }
                if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
                    self.files.insert(name.to_string());
                }
                // `:20-22` — the exception check uses `getFileInfo`, whose
                // type is the *second* dot segment.
                let info = FileInfo::from_path(&path);
                if exception_types.contains(&info.file_type.as_str()) {
                    exceptions.add_exception_word(&info.name);
                }
            }
        }
    }

    /// `exists` — `projectFilesCache.ts:26-29`. Basename match, any directory.
    pub fn exists(&self, name: &str) -> bool {
        self.files.contains(name)
    }

    /// `addUris` — `projectFilesCache.ts:35-37`.
    pub fn add_path(&mut self, path: &Path) {
        if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
            self.files.insert(name.to_string());
        }
    }

    /// `removeUris` — `projectFilesCache.ts:31-33`.
    pub fn remove_path(&mut self, path: &Path) {
        if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
            self.files.remove(name);
        }
    }

    pub fn clear(&mut self) {
        self.files.clear();
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &String> {
        self.files.iter()
    }
}
