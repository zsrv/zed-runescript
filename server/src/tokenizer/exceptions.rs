//! The word-exception trie (`src/parsing/wordExceptions.ts` +
//! `src/cache/class/Trie.ts`).
//!
//! Project resources whose names are not "standard" words — anything that is
//! not `.word`, `word:word` or `word` — cannot be recovered by the tokenizer's
//! character rules, so the reference extension pre-scans every project file for
//! `[header]` names, remembers the odd ones in a trie, and lets the tokenizer
//! consult that trie at every word boundary.
//!
//! The trie itself is deliberately generic: the completion cache reuses it.

use std::collections::BTreeMap;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct TrieNode {
    children: BTreeMap<u8, TrieNode>,
    end_of_word: bool,
}

/// A byte-keyed prefix tree.
///
/// Keys are bytes rather than `char`s so that [`Trie::match_longest`] returns a
/// length directly usable as a UTF-8 byte offset (the server's column unit).
/// Only whole inserted words are ever marked as ends, so a match length always
/// lands on a character boundary.
///
/// Children are ordered by byte rather than by insertion (the reference uses a
/// JS `Map`), which makes [`Trie::all_words`] and
/// [`Trie::find_all_with_prefix`] deterministic.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Trie {
    root: TrieNode,
    len: usize,
}

/// The tokenizer's view of the trie.
pub type ExceptionTrie = Trie;

impl Trie {
    pub fn new() -> Trie {
        Trie::default()
    }

    /// Insert `word`. Returns `false` for the empty word (which is never
    /// stored) or for a word that was already present.
    pub fn insert(&mut self, word: &str) -> bool {
        if word.is_empty() {
            return false;
        }
        let mut node = &mut self.root;
        for &byte in word.as_bytes() {
            node = node.children.entry(byte).or_default();
        }
        if node.end_of_word {
            return false;
        }
        node.end_of_word = true;
        self.len += 1;
        true
    }

    /// `wordExceptions.ts:21-25` — insert `word` only when it is not a
    /// standard word and is not already present.
    pub fn add_exception_word(&mut self, word: &str) -> bool {
        if is_standard_word(word) || self.has_word(word) {
            return false;
        }
        self.insert(word)
    }

    pub fn has_word(&self, word: &str) -> bool {
        if word.is_empty() {
            return false;
        }
        self.node_for(word.as_bytes())
            .is_some_and(|node| node.end_of_word)
    }

    /// The length in bytes of the longest stored word that `text` starts with
    /// at `at`, or `None` when no stored word matches there.
    pub fn match_longest(&self, text: &str, at: usize) -> Option<usize> {
        if at >= text.len() {
            return None;
        }
        let mut node = &self.root;
        let mut best = None;
        for (offset, &byte) in text.as_bytes()[at..].iter().enumerate() {
            match node.children.get(&byte) {
                Some(child) => node = child,
                None => break,
            }
            if node.end_of_word {
                best = Some(offset + 1);
            }
        }
        best
    }

    /// Every stored word beginning with `prefix`, `prefix` itself included when
    /// it is a word.
    pub fn find_all_with_prefix(&self, prefix: &str) -> Vec<String> {
        let mut words = Vec::new();
        if let Some(node) = self.node_for(prefix.as_bytes()) {
            collect(node, &mut prefix.as_bytes().to_vec(), &mut words);
        }
        words
    }

    pub fn all_words(&self) -> Vec<String> {
        let mut words = Vec::new();
        collect(&self.root, &mut Vec::new(), &mut words);
        words
    }

    /// `Trie.removeWord` — `src/cache/class/Trie.ts:69-88`. Returns whether a
    /// word was actually removed.
    ///
    /// The reference unmarks the end-of-word flag and then prunes the now
    /// childless nodes back up the path. Its walk-up skips any node whose
    /// character equals the word's last character (`:76`), which can leave a
    /// few empty nodes behind; that is invisible through every accessor, so
    /// this prunes the whole path instead.
    pub fn remove_word(&mut self, word: &str) -> bool {
        if word.is_empty() || !self.has_word(word) {
            return false;
        }
        remove_from(&mut self.root, word.as_bytes());
        self.len -= 1;
        true
    }

    pub fn clear(&mut self) {
        self.root = TrieNode::default();
        self.len = 0;
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn node_for(&self, bytes: &[u8]) -> Option<&TrieNode> {
        let mut node = &self.root;
        for byte in bytes {
            node = node.children.get(byte)?;
        }
        Some(node)
    }
}

/// Unmark `bytes` and drop every node on its path that is left with neither
/// children nor an end-of-word flag. The caller has already checked the word
/// is present.
fn remove_from(node: &mut TrieNode, bytes: &[u8]) -> bool {
    match bytes.split_first() {
        None => {
            node.end_of_word = false;
            node.children.is_empty()
        }
        Some((&byte, rest)) => {
            let Some(child) = node.children.get_mut(&byte) else {
                return false;
            };
            if remove_from(child, rest) {
                node.children.remove(&byte);
            }
            node.children.is_empty() && !node.end_of_word
        }
    }
}

fn collect(node: &TrieNode, acc: &mut Vec<u8>, words: &mut Vec<String>) {
    if node.end_of_word {
        // Every stored word is valid UTF-8, so every end-of-word path is too.
        if let Ok(word) = std::str::from_utf8(acc) {
            words.push(word.to_string());
        }
    }
    for (&byte, child) in &node.children {
        acc.push(byte);
        collect(child, acc, words);
        acc.pop();
    }
}

/// `wordExceptions.ts:4` — `/^(?:\.\w+|\w+:\w+|\w+)$/`.
pub fn is_standard_word(word: &str) -> bool {
    let bytes = word.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    // `\w+`
    if bytes.iter().all(|&b| is_word_byte(b)) {
        return true;
    }
    // `\.\w+`
    if bytes[0] == b'.' && bytes.len() > 1 && bytes[1..].iter().all(|&b| is_word_byte(b)) {
        return true;
    }
    // `\w+:\w+`
    if let Some(colon) = bytes.iter().position(|&b| b == b':') {
        let (head, tail) = (&bytes[..colon], &bytes[colon + 1..]);
        if !head.is_empty()
            && !tail.is_empty()
            && head.iter().all(|&b| is_word_byte(b))
            && tail.iter().all(|&b| is_word_byte(b))
        {
            return true;
        }
    }
    false
}

fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// `wordExceptions.ts:6-19` — every `[header]` name in `text`.
///
/// Mirrors `/\[([^\]]+)\]/g` applied **per line** (the reference is handed a
/// `string[]`), keeping everything after the first comma of the bracket's
/// contents and trimming it. The `STANDARD_WORD_REGEX` filter lives in
/// [`Trie::add_exception_word`], exactly as it does in the reference.
pub fn find_file_exception_words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    for line in text.split('\n') {
        let bytes = line.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] != b'[' {
                i += 1;
                continue;
            }
            let Some(close) = line[i + 1..].find(']') else {
                break;
            };
            if close == 0 {
                // `[]` — the regex needs at least one inner character.
                i += 1;
                continue;
            }
            let inner = &line[i + 1..i + 1 + close];
            let word = match inner.find(',') {
                Some(comma) => &inner[comma + 1..],
                None => inner,
            }
            .trim();
            if !word.is_empty() {
                words.push(word.to_string());
            }
            i += close + 2;
        }
    }
    words
}
