//! Document storage and LSP position conversion.
//!
//! **Column convention:** everywhere inside this server, a "column" is a
//! **UTF-8 byte offset within a line**. UTF-16 code units — the only encoding
//! Zed speaks (Z§B) — exist solely at the LSP boundary, and the conversion
//! lives in this module. Nothing else in the crate should call
//! `encode_utf16()`.

use std::collections::HashMap;

use tower_lsp::lsp_types::{Position, Range, Url};

use crate::tokenizer::ParserState;

/// A single open text document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    /// The full document text exactly as the client sent it.
    pub text: String,
    /// The client's version counter for this document.
    pub version: i32,
    /// The document split into lines, each **without** its line terminator
    /// (a trailing `\r` of a CRLF pair is stripped).
    pub lines: Vec<String>,
}

impl Document {
    /// Build a document from full text.
    pub fn new(text: String, version: i32) -> Document {
        let lines = split_lines(&text);
        Document {
            text,
            version,
            lines,
        }
    }

    /// The text of `line` (0-based), or `""` when out of range.
    pub fn line(&self, line: u32) -> &str {
        self.lines
            .get(line as usize)
            .map(String::as_str)
            .unwrap_or("")
    }

    /// Number of lines. Always at least 1.
    pub fn line_count(&self) -> u32 {
        self.lines.len() as u32
    }
}

/// Split text into lines, dropping the terminators.
///
/// `"a\nb"` and `"a\nb\n"` both keep `"a"` and `"b"`; the trailing newline of
/// the second additionally produces a final empty line, matching LSP's model
/// where a position may sit on the line after the last `\n`.
pub fn split_lines(text: &str) -> Vec<String> {
    text.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line).to_string())
        .collect()
}

/// The set of documents the client currently has open.
///
/// Alongside the text, the store keeps the tokenizer's **per-line end-states**
/// for each open document — the `states` half of
/// [`crate::tokenizer::parse_file`], which the reference keeps in its parser's
/// `endStateByLine` map (`lineParser.ts`). They are written by the rebuild
/// pipeline ([`crate::scan::rebuild_file`]) and read by any feature that has
/// to re-tokenize a single line from the right start state — completion and
/// signature help (Task 9), and the diagnostics that follow an edit (Task 8).
/// They live here rather than in the caches because their lifetime is exactly
/// a document's: an edit invalidates them, a close discards them.
#[derive(Debug, Default)]
pub struct DocumentStore {
    docs: HashMap<Url, Document>,
    states: HashMap<Url, Vec<ParserState>>,
}

impl DocumentStore {
    pub fn new() -> DocumentStore {
        DocumentStore::default()
    }

    /// `textDocument/didOpen`.
    pub fn open(&mut self, uri: Url, text: String, version: i32) {
        self.states.remove(&uri);
        self.docs.insert(uri, Document::new(text, version));
    }

    /// `textDocument/didChange` with full-document sync.
    pub fn change(&mut self, uri: &Url, text: String, version: i32) {
        // The cached end-states describe the *old* text; the rebuild that
        // follows this edit replaces them.
        self.states.remove(uri);
        match self.docs.get_mut(uri) {
            Some(doc) => {
                doc.lines = split_lines(&text);
                doc.text = text;
                doc.version = version;
            }
            // A change for a document we never saw an open for: keep it
            // anyway rather than dropping edits on the floor.
            None => {
                self.docs
                    .insert(uri.clone(), Document::new(text, version));
            }
        }
    }

    /// `textDocument/didClose`.
    pub fn close(&mut self, uri: &Url) {
        self.docs.remove(uri);
        self.states.remove(uri);
    }

    /// Record the tokenizer end-state of every line of an open document.
    ///
    /// A no-op for a document that is not open: nothing else would ever
    /// invalidate the entry.
    pub fn set_parser_states(&mut self, uri: &Url, states: Vec<ParserState>) {
        if self.docs.contains_key(uri) {
            self.states.insert(uri.clone(), states);
        }
    }

    /// The end-state of every line, if the document has been parsed since its
    /// last edit.
    pub fn parser_states(&self, uri: &Url) -> Option<&[ParserState]> {
        self.states.get(uri).map(Vec::as_slice)
    }

    /// The tokenizer state a line *starts* from: the previous line's
    /// end-state, or the default for line 0 and for an unparsed document.
    pub fn state_before(&self, uri: &Url, line: u32) -> ParserState {
        if line == 0 {
            return ParserState::new();
        }
        self.parser_states(uri)
            .and_then(|states| states.get(line as usize - 1))
            .cloned()
            .unwrap_or_default()
    }

    /// A snapshot of the document, if it is open.
    pub fn get(&self, uri: &Url) -> Option<Document> {
        self.docs.get(uri).cloned()
    }

    /// Borrow the document without cloning it.
    pub fn borrow(&self, uri: &Url) -> Option<&Document> {
        self.docs.get(uri)
    }

    pub fn contains(&self, uri: &Url) -> bool {
        self.docs.contains_key(uri)
    }

    pub fn len(&self) -> usize {
        self.docs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.docs.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&Url, &Document)> {
        self.docs.iter()
    }
}

// ---------------------------------------------------------------------------
// Position conversion
// ---------------------------------------------------------------------------

/// Internal (line, UTF-8 byte column) → LSP (line, UTF-16 column).
pub fn to_lsp_position(line: u32, byte_col: u32, doc: &Document) -> Position {
    Position {
        line,
        character: byte_to_utf16(doc.line(line), byte_col as usize),
    }
}

/// LSP (line, UTF-16 column) → internal (line, UTF-8 byte column).
pub fn from_lsp_position(pos: Position, doc: &Document) -> (u32, u32) {
    (
        pos.line,
        utf16_to_byte(doc.line(pos.line), pos.character as usize),
    )
}

/// Build an LSP range covering `[start_byte, end_byte)` on a single line.
pub fn to_lsp_range(line: u32, start_byte: u32, end_byte: u32, doc: &Document) -> Range {
    Range {
        start: to_lsp_position(line, start_byte, doc),
        end: to_lsp_position(line, end_byte, doc),
    }
}

/// UTF-8 byte offset within `line` → UTF-16 code-unit offset.
///
/// Offsets past the end clamp to the end; offsets inside a multi-byte
/// character snap down to that character's start.
pub fn byte_to_utf16(line: &str, byte_col: usize) -> u32 {
    let mut byte_col = byte_col.min(line.len());
    while byte_col > 0 && !line.is_char_boundary(byte_col) {
        byte_col -= 1;
    }
    line[..byte_col].encode_utf16().count() as u32
}

/// UTF-16 code-unit offset within `line` → UTF-8 byte offset.
///
/// Offsets past the end clamp to the end; an offset landing between the two
/// halves of a surrogate pair snaps down to that character's start.
pub fn utf16_to_byte(line: &str, utf16_col: usize) -> u32 {
    let mut units = 0usize;
    for (idx, ch) in line.char_indices() {
        if units >= utf16_col {
            return idx as u32;
        }
        let next = units + ch.len_utf16();
        if next > utf16_col {
            return idx as u32;
        }
        units = next;
    }
    line.len() as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(text: &str) -> Document {
        Document::new(text.to_string(), 1)
    }

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn ascii_positions_are_identity() {
        let d = doc("[proc,foo]\nreturn;\n");
        for col in 0..=10u32 {
            assert_eq!(
                to_lsp_position(0, col, &d),
                Position {
                    line: 0,
                    character: col
                },
                "byte col {col} should map to itself on an ASCII line"
            );
            assert_eq!(
                from_lsp_position(
                    Position {
                        line: 0,
                        character: col
                    },
                    &d
                ),
                (0, col)
            );
        }
    }

    #[test]
    fn bmp_multibyte_char_shifts_columns() {
        // "a€b": a = 1 byte, € = 3 bytes / 1 UTF-16 unit, b starts at byte 4.
        let d = doc("a€b");
        assert_eq!(d.line(0).len(), 5);

        assert_eq!(to_lsp_position(0, 0, &d).character, 0); // before 'a'
        assert_eq!(to_lsp_position(0, 1, &d).character, 1); // before '€'
        assert_eq!(to_lsp_position(0, 4, &d).character, 2); // before 'b'
        assert_eq!(to_lsp_position(0, 5, &d).character, 3); // end of line

        assert_eq!(from_lsp_position(pos(0, 0), &d), (0, 0));
        assert_eq!(from_lsp_position(pos(0, 1), &d), (0, 1));
        assert_eq!(from_lsp_position(pos(0, 2), &d), (0, 4));
        assert_eq!(from_lsp_position(pos(0, 3), &d), (0, 5));
    }

    #[test]
    fn supplementary_plane_char_costs_two_utf16_units() {
        // "a𝄞b": 𝄞 = 4 bytes / 2 UTF-16 units, so b starts at byte 5, unit 3.
        let d = doc("a𝄞b");
        assert_eq!(d.line(0).len(), 6);

        assert_eq!(to_lsp_position(0, 1, &d).character, 1); // before '𝄞'
        assert_eq!(to_lsp_position(0, 5, &d).character, 3); // before 'b'
        assert_eq!(to_lsp_position(0, 6, &d).character, 4); // end of line

        assert_eq!(from_lsp_position(pos(0, 1), &d), (0, 1));
        assert_eq!(from_lsp_position(pos(0, 3), &d), (0, 5));
        assert_eq!(from_lsp_position(pos(0, 4), &d), (0, 6));
    }

    #[test]
    fn conversions_clamp_and_snap() {
        let d = doc("a€b");
        // Past the end of the line.
        assert_eq!(to_lsp_position(0, 99, &d).character, 3);
        assert_eq!(from_lsp_position(pos(0, 99), &d), (0, 5));
        // Inside the '€' bytes: snap down to its start.
        assert_eq!(to_lsp_position(0, 2, &d).character, 1);
        assert_eq!(to_lsp_position(0, 3, &d).character, 1);
        // Between the surrogate halves of '𝄞': snap down to its start.
        let d2 = doc("a𝄞b");
        assert_eq!(from_lsp_position(pos(0, 2), &d2), (0, 1));
        // A line that does not exist.
        assert_eq!(to_lsp_position(7, 3, &d).character, 0);
        assert_eq!(from_lsp_position(pos(7, 3), &d), (7, 0));
    }

    #[test]
    fn range_helper_spans_a_word() {
        let d = doc("a€b");
        assert_eq!(
            to_lsp_range(0, 1, 4, &d),
            Range {
                start: pos(0, 1),
                end: pos(0, 2)
            }
        );
    }

    #[test]
    fn lines_drop_terminators_including_crlf() {
        assert_eq!(split_lines("a\nb"), vec!["a", "b"]);
        assert_eq!(split_lines("a\nb\n"), vec!["a", "b", ""]);
        assert_eq!(split_lines("a\r\nb\r\n"), vec!["a", "b", ""]);
        assert_eq!(split_lines(""), vec![""]);
        assert_eq!(doc("a\nb\n").line_count(), 3);
    }

    #[test]
    fn store_open_change_close() {
        let u = url("file:///w/engine.rs2");
        let mut store = DocumentStore::new();
        assert!(store.get(&u).is_none());

        store.open(u.clone(), "[proc,foo]\n".into(), 1);
        let d = store.get(&u).expect("open document");
        assert_eq!(d.version, 1);
        assert_eq!(d.lines, vec!["[proc,foo]", ""]);

        store.change(&u, "[proc,bar]\nreturn;\n".into(), 2);
        let d = store.get(&u).expect("changed document");
        assert_eq!(d.version, 2);
        assert_eq!(d.text, "[proc,bar]\nreturn;\n");
        assert_eq!(d.lines, vec!["[proc,bar]", "return;", ""]);
        assert_eq!(store.len(), 1);

        store.close(&u);
        assert!(store.get(&u).is_none());
        assert!(store.is_empty());
    }

    #[test]
    fn parser_states_live_exactly_as_long_as_the_document_text() {
        let u = url("file:///w/engine.rs2");
        let mut store = DocumentStore::new();

        // A document that is not open cannot have states.
        store.set_parser_states(&u, vec![ParserState::new()]);
        assert!(store.parser_states(&u).is_none());

        store.open(u.clone(), "[proc,foo]\n".into(), 1);
        let mut deep = ParserState::new();
        deep.brace_depth = 2;
        store.set_parser_states(&u, vec![ParserState::new(), deep.clone()]);
        assert_eq!(store.parser_states(&u).map(<[_]>::len), Some(2));

        // A line starts from the previous line's end-state; line 0 from the
        // default.
        assert_eq!(store.state_before(&u, 0), ParserState::new());
        assert_eq!(store.state_before(&u, 2), deep);
        // Out of range, and unparsed documents, fall back to the default.
        assert_eq!(store.state_before(&u, 99), ParserState::new());

        // An edit invalidates them; the rebuild that follows writes new ones.
        store.change(&u, "[proc,bar]\n".into(), 2);
        assert!(store.parser_states(&u).is_none());
        assert_eq!(store.state_before(&u, 1), ParserState::new());

        store.set_parser_states(&u, vec![deep.clone()]);
        store.close(&u);
        assert!(store.parser_states(&u).is_none());
    }

    fn pos(line: u32, character: u32) -> Position {
        Position { line, character }
    }
}
