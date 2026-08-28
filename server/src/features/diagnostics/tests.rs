//! Diagnostics tests — `src/core/diagnostics.ts` and the two
//! `src/diagnostics/*.ts` checks.
//!
//! The centrepiece is [`a_declaration_retracts_the_unknown_identifier_across_files`]:
//! a warning published for one file has to disappear when a *different* file
//! gains the declaration it was complaining about, without that file being
//! re-matched. That is the whole point of the keyed caches
//! (`diagnostics.ts:122-129`).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use tower_lsp::lsp_types::{DiagnosticSeverity, Url};

use super::*;
use crate::cache::RefRange;
use crate::scan::{self, World};
use crate::types::MatchTypeId;

// --------------------------------------------------------------------------
// fixture
// --------------------------------------------------------------------------

const ENGINE_RS2: &str = "\
[command,inv_add](inv $inv, obj $obj, int $count)(int)
[command,sound_synth](synth $synth, int $loops, int $delay)
[command,mes](string $text)
";
const SCRIPT_PACK: &str = "0=inv_add\n1=sound_synth\n2=mes\n";

/// An unknown proc (twice, so retraction has to clear both) and an unknown
/// synth *file*.
const B_RS2: &str = "\
[proc,b_proc](int $n)(int)
~missing_proc($n);
sound_synth(foo_sound, 1, 0);
~missing_proc($n);
return($n);
";

/// A map file written in its `l` form, which the file check has to rewrite to
/// `m` before looking for it. It lives in a pack because a mapfile word is only
/// reached once no earlier matcher claims it (`mapFileMatcher`, priority
/// 12500) — inside a resolved call its parameter type would claim it first.
const MAPS_PACK: &str = "0=l50_50\n";

/// The declaration that makes the unknown-proc warnings go away.
const A_RS2: &str = "\
[proc,missing_proc](int $n)(int)
return($n);
";

struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    fn build() -> Fixture {
        let fixture = Fixture {
            dir: tempfile::Builder::new()
                .prefix("runescript-diagnostics-")
                .tempdir()
                .expect("tempdir"),
        };
        fixture.write("engine.rs2", ENGINE_RS2);
        fixture.write("script.pack", SCRIPT_PACK);
        fixture.write("scripts/b.rs2", B_RS2);
        fixture.write("maps/maps.pack", MAPS_PACK);
        fixture
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.dir.path().join(rel)
    }

    fn write(&self, rel: &str, text: &str) -> PathBuf {
        let path = self.path(rel);
        std::fs::create_dir_all(path.parent().expect("fixture parent")).expect("mkdir");
        std::fs::write(&path, text).expect("write fixture file");
        path
    }

    /// A scanned world with the diagnostics store installed, as the backend
    /// installs it.
    fn scanned(&self) -> (World, Arc<Diagnostics>) {
        let mut world = World::new();
        world.roots = vec![self.root().to_path_buf()];
        let store = Diagnostics::install(&mut world);
        scan::full_scan(self.root(), &mut world);
        (world, store)
    }
}

/// The messages published for a file, in the order they were published.
fn messages(store: &Diagnostics, path: &Path) -> Vec<String> {
    store
        .published_for(path)
        .into_iter()
        .map(|diagnostic| diagnostic.message)
        .collect()
}

/// The `(line, start, end)` of every published diagnostic for a file.
fn ranges(store: &Diagnostics, path: &Path) -> Vec<RefRange> {
    store
        .published_for(path)
        .into_iter()
        .map(|diagnostic| diagnostic.range)
        .collect()
}

// --------------------------------------------------------------------------
// the two checks
// --------------------------------------------------------------------------

#[test]
fn an_undeclared_proc_reference_is_an_unknown_identifier_warning() {
    let fixture = Fixture::build();
    let (_world, store) = fixture.scanned();

    assert_eq!(
        messages(&store, &fixture.path("scripts/b.rs2")),
        vec![
            "Unknown proc: missing_proc".to_string(),
            "Refers to file foo_sound.synth, but it doesn't exist".to_string(),
            "Unknown proc: missing_proc".to_string(),
        ],
        "V§9: one unknown-identifier warning per undeclared reference, one \
         unknown-file warning per missing file, in match order"
    );
    assert_eq!(
        messages(&store, &fixture.path("maps/maps.pack")),
        vec!["Refers to file m50_50.jm2, but it doesn't exist".to_string()],
        "`l50_50` names `m50_50.jm2` (unknownFileDiagnostic.ts:56-60)"
    );
}

#[test]
fn the_declaring_file_gets_no_warning_of_its_own() {
    let fixture = Fixture::build();
    fixture.write("scripts/a.rs2", A_RS2);
    let (_world, store) = fixture.scanned();

    assert!(
        messages(&store, &fixture.path("scripts/a.rs2")).is_empty(),
        "a declaration is not an unknown identifier"
    );
    assert_eq!(
        messages(&store, &fixture.path("scripts/b.rs2")),
        vec!["Refers to file foo_sound.synth, but it doesn't exist".to_string()],
        "the proc is declared now, so only the file check fires"
    );
}

#[test]
fn the_range_is_the_word_with_its_end_pushed_one_past() {
    let fixture = Fixture::build();
    let (_world, store) = fixture.scanned();

    // `~missing_proc($n);` — the `~` is not part of the word.
    let first = ranges(&store, &fixture.path("scripts/b.rs2"))[0];
    assert_eq!(first, (1, 1, 12), "line, start, inclusive end of the word");

    let lsp = super::to_lsp(
        &RawDiagnostic::new(first, "Unknown proc: missing_proc".to_string()),
        Some("~missing_proc($n);"),
    );
    assert_eq!(lsp.range.start.character, 1);
    assert_eq!(
        lsp.range.end.character, 13,
        "`diagnostics.ts:85` — the end column is the word's end + 1"
    );
    assert_eq!(lsp.severity, Some(DiagnosticSeverity::WARNING));
    assert_eq!(lsp.source.as_deref(), Some("runescript"));
}

#[test]
fn exempt_match_types_never_diagnose() {
    let fixture = Fixture::build();
    let (world, store) = fixture.scanned();
    let path = fixture.path("scripts/b.rs2");

    // `$n` is a LOCAL_VAR (`cache: false`), `1`/`0` are NUMBERs (`noop`), and
    // `int`/`return` are TYPE/KEYWORD (`noop`). None of them is cached, so
    // none of them could resolve — and none of them may warn.
    for (line, column) in [(0, 14), (1, 15), (2, 27), (4, 0)] {
        assert!(
            !world.diagnostic_at(&path, line, column),
            "an exempt match type diagnosed at {line}:{column}: {:?}",
            messages(&store, &path)
        );
    }
    assert_eq!(
        messages(&store, &path).len(),
        3,
        "exactly the three warnings of the two real checks"
    );
}

#[test]
fn a_synth_that_exists_is_not_reported() {
    let fixture = Fixture::build();
    fixture.write("sounds/foo_sound.synth", "");
    let (_world, store) = fixture.scanned();

    assert!(
        !messages(&store, &fixture.path("scripts/b.rs2"))
            .iter()
            .any(|message| message.contains("foo_sound")),
        "the file is in the project-file set, so nothing is missing"
    );
}

#[test]
fn a_map_file_is_looked_up_under_its_m_name() {
    let fixture = Fixture::build();
    fixture.write("maps/m50_50.jm2", "");
    let (_world, store) = fixture.scanned();

    assert!(
        messages(&store, &fixture.path("maps/maps.pack")).is_empty(),
        "`l50_50` names `m50_50.jm2`, which now exists \
         (unknownFileDiagnostic.ts:56-60)"
    );
}

// --------------------------------------------------------------------------
// retraction and injection
// --------------------------------------------------------------------------

#[test]
fn a_declaration_retracts_the_unknown_identifier_across_files() {
    let fixture = Fixture::build();
    let (mut world, store) = fixture.scanned();
    let b = fixture.path("scripts/b.rs2");

    assert_eq!(messages(&store, &b).len(), 3);
    store.drain();

    // A new file declares the proc. `b.rs2` is never re-matched.
    let a = fixture.write("scripts/a.rs2", A_RS2);
    scan::create_file(&a, &mut world);

    assert_eq!(
        messages(&store, &b),
        vec!["Refers to file foo_sound.synth, but it doesn't exist".to_string()],
        "`diagnostics.ts:122-129` — both unknown-proc warnings are retracted"
    );
    let republished: Vec<PathBuf> = store.drain().into_iter().map(|(path, _)| path).collect();
    assert!(
        republished.contains(&b),
        "the affected file has to be republished: {republished:?}"
    );
}

#[test]
fn removing_a_declaration_injects_the_warning_back_into_every_reference() {
    let fixture = Fixture::build();
    let a = fixture.write("scripts/a.rs2", A_RS2);
    let (mut world, store) = fixture.scanned();
    let b = fixture.path("scripts/b.rs2");
    assert_eq!(messages(&store, &b).len(), 1, "only the file check");
    store.drain();

    // The declaration is edited away; `b.rs2` is not re-matched.
    fixture.write(
        "scripts/a.rs2",
        "[proc,something_else](int $n)(int)\nreturn($n);\n",
    );
    scan::rebuild_file(&a, &mut world);

    let messages = messages(&store, &b);
    assert_eq!(
        messages
            .iter()
            .filter(|m| *m == "Unknown proc: missing_proc")
            .count(),
        2,
        "`diagnostics.ts:131-148` — one per reference, via getFullName: {messages:?}"
    );
    let republished: Vec<PathBuf> = store.drain().into_iter().map(|(path, _)| path).collect();
    assert!(republished.contains(&b), "{republished:?}");
}

#[test]
fn deleting_the_declaring_file_injects_the_warning_back() {
    let fixture = Fixture::build();
    let a = fixture.write("scripts/a.rs2", A_RS2);
    let (mut world, store) = fixture.scanned();
    let b = fixture.path("scripts/b.rs2");
    assert_eq!(messages(&store, &b).len(), 1);

    std::fs::remove_file(&a).expect("remove");
    scan::delete_file(&a, &mut world);

    assert_eq!(
        messages(&store, &b)
            .iter()
            .filter(|m| *m == "Unknown proc: missing_proc")
            .count(),
        2,
        "`eventHandlers.ts:167` runs handleFileUpdate *before* clearFile, so \
         the identifier still has its references"
    );
    assert!(
        messages(&store, &a).is_empty(),
        "the deleted file's own diagnostics are cleared (`:168`)"
    );
}

#[test]
fn creating_a_missing_file_retracts_its_unknown_file_warnings() {
    let fixture = Fixture::build();
    let (mut world, store) = fixture.scanned();
    let b = fixture.path("scripts/b.rs2");
    assert_eq!(messages(&store, &b).len(), 3);

    let synth = fixture.write("sounds/foo_sound.synth", "");
    scan::create_file(&synth, &mut world);

    assert!(
        !messages(&store, &b)
            .iter()
            .any(|message| message.contains("foo_sound")),
        "`diagnostics.ts:172-178` — the warning is retracted on create"
    );
}

#[test]
fn deleting_a_referenced_file_injects_an_unknown_file_warning() {
    let fixture = Fixture::build();
    let synth = fixture.write("sounds/foo_sound.synth", "");
    let (mut world, store) = fixture.scanned();
    let b = fixture.path("scripts/b.rs2");
    assert!(!messages(&store, &b)
        .iter()
        .any(|message| message.contains("foo_sound")));

    std::fs::remove_file(&synth).expect("remove");
    scan::delete_file(&synth, &mut world);

    assert!(
        messages(&store, &b)
            .contains(&"Refers to file foo_sound.synth, but it doesn't exist".to_string()),
        "`diagnostics.ts:180-204`: {:?}",
        messages(&store, &b)
    );
}

/// The reference finds the match type by `fileTypes.includes(type)`
/// (`diagnostics.ts:187`), which for a declared config type such as `.obj`
/// picks OBJ and injects a bogus "refers to file" warning on every obj
/// reference. Only the file-named types can ever *have* an unknown-file
/// warning, so only they may have one injected.
#[test]
fn deleting_a_config_file_injects_no_unknown_file_warning() {
    let fixture = Fixture::build();
    fixture.write("data/obj.pack", "0=bones\n");
    let bones = fixture.write("data/bones.obj", "[bones]\nname=Bones\n");
    fixture.write(
        "scripts/c.rs2",
        "[proc,c_proc](int $n)(int)\ninv_add(inv_bank, bones, $n);\nreturn($n);\n",
    );
    let (mut world, store) = fixture.scanned();
    let c = fixture.path("scripts/c.rs2");

    std::fs::remove_file(&bones).expect("remove");
    scan::delete_file(&bones, &mut world);

    assert!(
        !messages(&store, &c)
            .iter()
            .any(|message| message.starts_with("Refers to file")),
        "an obj is not a file-named match type: {:?}",
        messages(&store, &c)
    );
    assert!(
        messages(&store, &c).contains(&"Unknown obj: bones".to_string()),
        "the declaration is gone, so the identifier warning is injected: {:?}",
        messages(&store, &c)
    );
}

// --------------------------------------------------------------------------
// lifecycle
// --------------------------------------------------------------------------

#[test]
fn rebuilding_a_file_replaces_its_diagnostics_rather_than_appending() {
    let fixture = Fixture::build();
    let (mut world, store) = fixture.scanned();
    let b = fixture.path("scripts/b.rs2");

    // A full scan matches the active file twice (the second pass, then
    // `rebuildActiveFile`), and every later keystroke matches it again.
    scan::open_document(&b, &mut world);
    scan::rebuild_file(&b, &mut world);
    scan::rebuild_file(&b, &mut world);

    assert_eq!(
        messages(&store, &b).len(),
        3,
        "a rebuild must be idempotent: {:?}",
        messages(&store, &b)
    );
}

#[test]
fn a_rescan_clears_everything_and_republishes() {
    let fixture = Fixture::build();
    let (mut world, store) = fixture.scanned();
    let b = fixture.path("scripts/b.rs2");
    store.drain();

    std::fs::write(&b, "[proc,b_proc](int $n)(int)\nreturn($n);\n").expect("write");
    let roots = world.roots.clone();
    scan::full_scan_roots(&roots, &mut world);

    assert!(messages(&store, &b).is_empty());
    let drained = store.drain();
    assert!(
        drained
            .iter()
            .any(|(path, list)| path == &b && list.is_empty()),
        "a file that lost its diagnostics must be republished empty: {drained:?}"
    );
}

#[test]
fn the_disabled_setting_publishes_an_empty_list() {
    let fixture = Fixture::build();
    let (mut world, store) = fixture.scanned();
    let b = fixture.path("scripts/b.rs2");
    assert_eq!(messages(&store, &b).len(), 3);
    store.drain();

    world.settings.diagnostics_enabled = false;
    scan::rebuild_file(&b, &mut world);

    assert!(messages(&store, &b).is_empty());
    let drained = store.drain();
    assert!(
        drained
            .iter()
            .any(|(path, list)| path == &b && list.is_empty()),
        "the reference clears the file's diagnostics (`diagnostics.ts:71`): {drained:?}"
    );
}

#[test]
fn a_file_outside_the_gate_is_cleared() {
    // No `script.pack`, so `.rs2` files get no advanced features at all.
    let fixture = Fixture::build();
    std::fs::remove_file(fixture.path("script.pack")).expect("remove");
    let (_world, store) = fixture.scanned();

    assert!(
        messages(&store, &fixture.path("scripts/b.rs2")).is_empty(),
        "`diagnostics.ts:72-75` — isAdvancedFeaturesEnabled gates the whole file"
    );
}

// --------------------------------------------------------------------------
// the hover suppression seam, and publishing
// --------------------------------------------------------------------------

#[test]
fn the_store_answers_the_hover_suppression_query() {
    let fixture = Fixture::build();
    let (world, _store) = fixture.scanned();
    let b = fixture.path("scripts/b.rs2");

    assert!(world.diagnostic_at(&b, 1, 1), "the word's first column");
    assert!(world.diagnostic_at(&b, 1, 12), "the word's last column");
    assert!(
        !world.diagnostic_at(&b, 1, 0),
        "the `~` is outside the word"
    );
    assert!(!world.diagnostic_at(&b, 1, 13), "one past the word");
    assert!(!world.diagnostic_at(&b, 0, 1), "a different line");
}

#[test]
fn hover_is_suppressed_where_a_diagnostic_sits() {
    let fixture = Fixture::build();
    let (mut world, _store) = fixture.scanned();
    let b = fixture.path("scripts/b.rs2");
    let uri = Url::from_file_path(&b).expect("absolute");
    world.docs.open(uri.clone(), B_RS2.to_string(), 1);
    scan::open_document(&b, &mut world);

    let at = tower_lsp::lsp_types::Position {
        line: 1,
        character: 3,
    };
    assert!(
        crate::features::hover::hover(&world, &uri, at).is_none(),
        "`hoverProvider.ts:50-53` — the client shows the diagnostic instead"
    );
}

#[test]
fn publishing_converts_to_utf16_outside_the_lock() {
    let fixture = Fixture::build();
    // The reference sits behind two two-byte characters, so its UTF-16 columns
    // are four below its byte ones.
    fixture.write(
        "scripts/wide.rs2",
        "[proc,wide]()\nmes(\"héllü\"); ~missing_proc(1);\n",
    );
    let (world, _store) = fixture.scanned();

    let published = super::take_pending(&world).resolve();
    let wide = Url::from_file_path(fixture.path("scripts/wide.rs2")).expect("absolute");
    let (_, diagnostics) = published
        .iter()
        .find(|(uri, _)| uri == &wide)
        .expect("wide.rs2 was published");
    let diagnostic = &diagnostics[0];
    assert_eq!(diagnostic.range.start.line, 1);
    assert_eq!(
        diagnostic.range.start.character, 15,
        "byte column 17 is UTF-16 column 15"
    );
    assert_eq!(diagnostic.range.end.character, 27);
    assert_eq!(diagnostic.message, "Unknown proc: missing_proc");
}

#[test]
fn only_changed_files_are_republished() {
    let fixture = Fixture::build();
    let (mut world, store) = fixture.scanned();
    let drained: Vec<PathBuf> = store.drain().into_iter().map(|(path, _)| path).collect();
    assert_eq!(
        drained,
        vec![
            fixture.path("maps/maps.pack"),
            fixture.path("scripts/b.rs2")
        ],
        "only the files that actually have diagnostics, in path order"
    );
    assert!(store.drain().is_empty(), "draining twice publishes nothing");

    // A rebuild that changes nothing must not republish either.
    scan::rebuild_file(&fixture.path("scripts/b.rs2"), &mut world);
    assert!(store.drain().is_empty());
}

#[test]
fn the_identifier_key_cache_is_keyed_by_name_and_match_type() {
    let fixture = Fixture::build();
    let (_world, store) = fixture.scanned();
    let key = ("missing_proc".to_string(), MatchTypeId::Proc);
    assert_eq!(
        store.unknown_identifier_files(&key),
        vec![fixture.path("scripts/b.rs2")],
        "`unknownIdentifierDiagnostic.ts:44-50`"
    );
    assert_eq!(
        store.unknown_file_files("foo_sound.synth"),
        vec![fixture.path("scripts/b.rs2")],
        "`unknownFileDiagnostic.ts:35-41`"
    );
}
