//! Workspace scan and incremental rebuild tests.
//!
//! The centrepiece is [`incremental_rebuild_equals_a_full_scan`]: an edit
//! followed by `rebuild_file` must leave the identifier cache byte-identical
//! to what a from-scratch `full_scan` of the edited tree produces. Every later
//! feature reads that cache, so if the two ever diverge, every feature is
//! wrong the moment the user types.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use super::*;
use crate::cache::IdentifierCache;
use crate::filetype::FileKind;
use crate::gating::advanced_features_enabled;
use crate::types::MatchTypeId;

// --------------------------------------------------------------------------
// fixture
// --------------------------------------------------------------------------

const ENGINE_RS2: &str = "[command,inv_add](inv $inv, obj $obj, int $count)(int)\n";
const SCRIPT_PACK: &str = "0=inv_add\n";
const A_RS2: &str = "\
[proc,a_proc](int $count)(int)
inv_add(inv_bank, obj_bones, $count);
return($count);

[proc,other_proc](int $count)(int)
return($count);
";
const B_RS2: &str = "\
[proc,b_proc](int $n)(int)
return(~a_proc($n));
";
const B_RS2_EDITED: &str = "\
[proc,b_proc](int $n)(int)
return(~other_proc($n));
";
const GOBLIN_NPC: &str = "[goblin]\nname=Goblin\n";
const NPC_PACK: &str = "0=goblin\n";

struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    /// The workspace the brief specifies: an engine command, a script pack, two
    /// scripts that reference each other, and a config file with its own pack.
    fn build() -> Fixture {
        let fixture = Fixture {
            dir: tempfile::Builder::new()
                .prefix("runescript-scan-")
                .tempdir()
                .expect("tempdir"),
        };
        fixture.write("engine.rs2", ENGINE_RS2);
        fixture.write("script.pack", SCRIPT_PACK);
        fixture.write("scripts/a.rs2", A_RS2);
        fixture.write("scripts/b.rs2", B_RS2);
        fixture.write("data/goblin.npc", GOBLIN_NPC);
        fixture.write("data/npc.pack", NPC_PACK);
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

    fn scanned(&self) -> World {
        let mut world = World::new();
        world.roots = vec![self.root().to_path_buf()];
        full_scan(self.root(), &mut world);
        world
    }
}

/// A readable, order-independent rendering of the identifier cache.
///
/// The equivalence assertion compares this *and* the cache itself: the dump
/// gives a diffable failure message, `PartialEq` guarantees nothing the dump
/// omits (pack ids, hover blocks, signatures, comparison types) diverged
/// either.
fn dump(cache: &IdentifierCache) -> Vec<String> {
    let mut lines: Vec<String> = cache
        .keys()
        .into_iter()
        .map(|key| {
            let identifier = cache.get_by_key(&key).expect("key from the cache itself");
            let declaration = match &identifier.declaration {
                Some((path, range)) => format!("{}@{:?}", file_name(path), range),
                None => "-".to_string(),
            };
            let mut references: Vec<String> = identifier
                .references
                .iter()
                .map(|(path, ranges)| format!("{}{:?}", file_name(path), ranges))
                .collect();
            references.sort();
            format!(
                "{}/{:?} decl={declaration} refs=[{}]",
                key.0,
                key.1,
                references.join(" ")
            )
        })
        .collect();
    lines.sort();
    lines
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_string()
}

fn refs_in(world: &World, name: &str, match_id: MatchTypeId, file: &str) -> Vec<(u32, u32, u32)> {
    world
        .caches
        .identifiers
        .get(name, match_id)
        .map(|identifier| {
            identifier
                .references
                .iter()
                .filter(|(path, _)| file_name(path) == file)
                .flat_map(|(_, ranges)| ranges.iter().copied())
                .collect()
        })
        .unwrap_or_default()
}

// --------------------------------------------------------------------------
// file-type sets
// --------------------------------------------------------------------------

#[test]
fn monitored_file_types_are_pack_plus_every_non_reference_only_type() {
    let monitored = monitored_file_types();
    assert!(monitored.contains(&"pack"), "{monitored:?}");
    assert!(monitored.contains(&"rs2"));
    assert!(monitored.contains(&"npc"));
    assert!(monitored.contains(&"if"), "COMPONENT is not referenceOnly");

    // The family ruling: every `fileTypes: ['rs2']` match type covers the
    // other four script languages too.
    for suffix in ["cs2", "ls2", "ss2", "gs2"] {
        assert!(monitored.contains(&suffix), "{suffix} is RuneScript");
    }

    // referenceOnly types contribute to `allFileTypes` only (`manager.ts:212`).
    for suffix in ["synth", "mid", "jm2", "ob2"] {
        assert!(
            !monitored.contains(&suffix),
            "{suffix} is referenceOnly and must not be scanned"
        );
        assert!(
            all_file_types().contains(&suffix),
            "{suffix} must still be watched"
        );
    }

    // 26 distinct `fileTypes` in `matchType.ts`, plus `pack`, plus the four
    // extra script languages. (The brief's "30 suffixes + pack" counts the 30
    // *languages* of `filetype.rs` instead, which is a different set: it has
    // `order`/`opt`, which no match type names, and lacks `synth`/`mid`/`ob2`,
    // which are asset files with no language.)
    assert_eq!(all_file_types().len(), 31, "{:?}", all_file_types());
    assert_eq!(monitored.len(), 27, "{monitored:?}");
}

#[test]
fn project_files_suffixes_are_a_different_set() {
    // `projectFilesCache.ts:14` tracks `ob2` (a referenceOnly model file) but
    // not, say, `dbrow`, which has no fileNamePostProcessor.
    let project = crate::cache::project_files::monitored_suffixes();
    assert!(project.contains(&"ob2"));
    assert!(!monitored_file_types().contains(&"ob2"));
    assert!(monitored_file_types().contains(&"dbrow"));
    assert!(!project.contains(&"dbrow"));
}

#[test]
fn workspace_files_are_sorted_and_skip_excluded_dirs() {
    let fixture = Fixture::build();
    fixture.write("node_modules/pkg/ignored.rs2", "[proc,ignored]\n");
    fixture.write("notes.md", "not a runescript file\n");

    // Sorted by full path — `data/` before the root's own files, `scripts/`
    // last — which is what makes a scan reproducible.
    let files = workspace_files(fixture.root());
    let relative: Vec<String> = files
        .iter()
        .map(|path| {
            path.strip_prefix(fixture.root())
                .expect("under the root")
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect();
    assert_eq!(
        relative,
        vec![
            "data/goblin.npc",
            "data/npc.pack",
            "engine.rs2",
            "script.pack",
            "scripts/a.rs2",
            "scripts/b.rs2",
        ],
        "sorted, monitored files only: {files:?}"
    );
}

// --------------------------------------------------------------------------
// full scan
// --------------------------------------------------------------------------

#[test]
fn full_scan_indexes_declarations_and_cross_file_references() {
    let fixture = Fixture::build();
    let world = fixture.scanned();

    // The proc declared in a.rs2, referenced from b.rs2.
    let proc = world
        .caches
        .identifiers
        .get("a_proc", MatchTypeId::Proc)
        .expect("a_proc is cached");
    assert_eq!(
        proc.declaration.as_ref().map(|(path, _)| file_name(path)),
        Some("a.rs2".to_string())
    );
    assert_eq!(
        refs_in(&world, "a_proc", MatchTypeId::Proc, "b.rs2").len(),
        1,
        "b.rs2 references a_proc"
    );

    // The command declared in engine.rs2 resolves from a.rs2 — which only
    // works because pass 1 declared it before pass 2 matched a.rs2.
    let command = world
        .caches
        .identifiers
        .get("inv_add", MatchTypeId::Command)
        .expect("inv_add is cached");
    assert_eq!(
        command
            .declaration
            .as_ref()
            .map(|(path, _)| file_name(path)),
        Some("engine.rs2".to_string())
    );
    assert_eq!(
        refs_in(&world, "inv_add", MatchTypeId::Command, "a.rs2").len(),
        1
    );

    // The npc declared in a config file.
    let npc = world
        .caches
        .identifiers
        .get("goblin", MatchTypeId::Npc)
        .expect("goblin is cached");
    assert_eq!(
        npc.declaration.as_ref().map(|(path, _)| file_name(path)),
        Some("goblin.npc".to_string())
    );
    // `npc.pack` gives it its numeric id.
    assert_eq!(npc.pack_id.as_deref(), Some("0"));

    // Gating: engine.rs2 + script.pack for scripts, npc.pack for npcs.
    assert!(advanced_features_enabled(
        FileKind::Rs2,
        &world.project_files,
        true
    ));
    assert!(advanced_features_enabled(
        FileKind::Npc,
        &world.project_files,
        true
    ));
    assert!(world.features_enabled(&fixture.path("scripts/a.rs2")));
    assert!(world.features_enabled(&fixture.path("data/goblin.npc")));
    // Nothing declares a `loc.pack`, so loc files stay ungated.
    assert!(!world.features_enabled(&fixture.path("data/tree.loc")));

    assert!(world.scanned);
}

#[test]
fn full_scan_populates_project_files_before_matching() {
    let fixture = Fixture::build();
    // A loc referencing `bank_booth_a.ob2` only normalizes to `bank_booth`
    // when a shape file exists in the project-file set — which is only true if
    // the project files were rebuilt before the matching passes.
    fixture.write("models/bank_booth_a.ob2", "");
    fixture.write("data/booth.loc", "[bank_booth]\nmodel=bank_booth_a\n");
    fixture.write("data/loc.pack", "0=bank_booth\n");

    let world = fixture.scanned();
    assert!(
        world
            .caches
            .identifiers
            .contains("bank_booth", MatchTypeId::Model),
        "MODEL reference must be normalized: {:?}",
        world.caches.identifiers.keys()
    );
    assert!(!world
        .caches
        .identifiers
        .contains("bank_booth_a", MatchTypeId::Model));
}

#[test]
fn a_second_workspace_folder_does_not_erase_the_first() {
    let first = Fixture::build();
    let second = Fixture {
        dir: tempfile::Builder::new()
            .prefix("runescript-scan-2-")
            .tempdir()
            .expect("tempdir"),
    };
    second.write("data/rat.npc", "[rat]\nname=Rat\n");
    second.write("data/npc.pack", "0=rat\n");
    second.write("scripts/z.rs2", "[proc,z_proc](int $n)(int)\nreturn($n);\n");

    let mut world = World::new();
    world.roots = vec![first.root().to_path_buf(), second.root().to_path_buf()];
    let stats = full_scan_roots(&world.roots.clone(), &mut world);

    assert_eq!(stats.files, 9, "both folders are scanned in one pass");
    assert!(world
        .caches
        .identifiers
        .contains("goblin", MatchTypeId::Npc));
    assert!(world.caches.identifiers.contains("rat", MatchTypeId::Npc));
    assert!(world
        .caches
        .identifiers
        .contains("a_proc", MatchTypeId::Proc));
    assert!(world
        .caches
        .identifiers
        .contains("z_proc", MatchTypeId::Proc));
    // The project-file set spans both folders too. (`.npc` is deliberately
    // absent from it: `projectFilesCache.ts:14` tracks `pack`/`rs2`/`ob2` plus
    // the file-named types only.)
    assert!(world.project_files.exists("engine.rs2"));
    assert!(world.project_files.exists("z.rs2"));
}

#[test]
fn full_scan_leaves_no_active_file_cache_behind() {
    let fixture = Fixture::build();
    let world = fixture.scanned();
    assert_eq!(world.caches.active.file(), None);
}

// --------------------------------------------------------------------------
// incremental rebuild
// --------------------------------------------------------------------------

#[test]
fn incremental_rebuild_equals_a_full_scan() {
    let fixture = Fixture::build();
    let mut incremental = fixture.scanned();

    // The edit: b.rs2 now calls `other_proc` instead of `a_proc`.
    fixture.write("scripts/b.rs2", B_RS2_EDITED);
    let b = fixture.path("scripts/b.rs2");
    let update = rebuild_file(&b, &mut incremental).expect("b.rs2 is monitored");
    assert!(
        update.is_empty(),
        "renaming a reference declares nothing: {update:?}"
    );

    assert!(
        refs_in(&incremental, "a_proc", MatchTypeId::Proc, "b.rs2").is_empty(),
        "the old reference must be gone"
    );
    assert_eq!(
        refs_in(&incremental, "other_proc", MatchTypeId::Proc, "b.rs2").len(),
        1,
        "the new reference must be recorded"
    );

    // The property: a rebuild is indistinguishable from a fresh scan.
    let fresh = fixture.scanned();
    assert_eq!(
        dump(&incremental.caches.identifiers),
        dump(&fresh.caches.identifiers)
    );
    assert!(
        incremental.caches.identifiers == fresh.caches.identifiers,
        "identifier caches differ in a field the dump does not render"
    );
}

#[test]
fn rebuilding_a_declaration_change_equals_a_full_scan() {
    let fixture = Fixture::build();
    let mut incremental = fixture.scanned();

    // Renaming the *declaration* — the harder case: an identifier disappears,
    // another is created, and b.rs2's reference is left dangling.
    fixture.write("scripts/a.rs2", &A_RS2.replace("other_proc", "third_proc"));
    let a = fixture.path("scripts/a.rs2");
    let update = rebuild_file(&a, &mut incremental).expect("a.rs2 is monitored");
    assert_eq!(
        update.added,
        vec![("third_proc".to_string(), MatchTypeId::Proc)]
    );
    assert_eq!(
        update.removed,
        vec![("other_proc".to_string(), MatchTypeId::Proc)]
    );

    let fresh = fixture.scanned();
    assert_eq!(
        dump(&incremental.caches.identifiers),
        dump(&fresh.caches.identifiers)
    );
    assert!(incremental.caches.identifiers == fresh.caches.identifiers);
}

#[test]
fn rebuild_preserves_the_active_file_cache_of_another_file() {
    let fixture = Fixture::build();
    let mut world = fixture.scanned();

    // Open a.rs2: it becomes the active document and the cache holds it.
    let a = fixture.path("scripts/a.rs2");
    open_document(&a, &mut world);
    assert_eq!(world.caches.active.file(), Some(a.as_path()));
    let expected = world.caches.active.all_matches().len();

    // Rebuilding another file must not take a.rs2's cache with it
    // (`manager.ts:121-137`).
    rebuild_file(&fixture.path("scripts/b.rs2"), &mut world);
    assert_eq!(
        world.caches.active.file(),
        Some(a.as_path()),
        "the active-file cache must be restored"
    );
    assert_eq!(world.caches.active.all_matches().len(), expected);

    // Rebuilding the active file itself leaves it active, freshly built.
    rebuild_file(&a, &mut world);
    assert_eq!(world.caches.active.file(), Some(a.as_path()));
}

/// The regression the reviewer traced: deriving "is this the active file?"
/// from the active *cache* is self-fulfilling — the first document opened
/// after a scan would stay active forever, and every document opened after it
/// would be snapshot-and-restored away, so hover/completion/semantic tokens
/// would answer for the wrong file (or not at all) from the second document on.
#[test]
fn the_second_opened_document_becomes_the_active_one() {
    let fixture = Fixture::build();
    let mut world = fixture.scanned();
    let a = fixture.path("scripts/a.rs2");
    let b = fixture.path("scripts/b.rs2");

    open_document(&a, &mut world);
    assert_eq!(world.active_document.as_deref(), Some(a.as_path()));
    assert_eq!(world.caches.active.file(), Some(a.as_path()));

    open_document(&b, &mut world);
    assert_eq!(world.active_document.as_deref(), Some(b.as_path()));
    assert_eq!(
        world.caches.active.file(),
        Some(b.as_path()),
        "the newly opened document must become the active one"
    );

    // And the cache really answers for b: `~a_proc` is on b.rs2's line 1, and
    // the guarded getters only answer for the file the cache holds.
    let proc = world
        .caches
        .active
        .get_by_line_index(&b, 1, 8)
        .expect("b.rs2's proc call is in the active cache");
    assert_eq!(proc.word, "a_proc");
    assert!(
        world.caches.active.get_by_line_index(&a, 1, 0).is_none(),
        "the cache must no longer answer for a.rs2"
    );

    // Closing b leaves no active document, and drops its cache rather than
    // leaving a buffer-less file active.
    close_document(&b, &mut world);
    assert_eq!(world.active_document, None);
    assert_eq!(world.caches.active.file(), None);
    // Closing does not lose what the file declared — it is re-indexed from
    // disk.
    assert!(world
        .caches
        .identifiers
        .contains("b_proc", MatchTypeId::Proc));
}

#[test]
fn a_rescan_re_points_the_active_file_cache() {
    // `rebuildActiveFile` — `manager.ts:56`: a branch switch rescan must leave
    // the user's document cached, not whichever file was scanned last.
    let fixture = Fixture::build();
    let mut world = fixture.scanned();
    let a = fixture.path("scripts/a.rs2");
    open_document(&a, &mut world);

    full_scan(fixture.root(), &mut world);
    assert_eq!(world.caches.active.file(), Some(a.as_path()));
}

#[test]
fn rebuild_prefers_the_open_buffer_over_the_file_on_disk() {
    let fixture = Fixture::build();
    let mut world = fixture.scanned();
    let b = fixture.path("scripts/b.rs2");
    let uri = Url::from_file_path(&b).expect("absolute path");

    world.docs.open(uri.clone(), B_RS2_EDITED.to_string(), 1);
    rebuild_file(&b, &mut world).expect("rebuilt from the buffer");

    assert_eq!(
        refs_in(&world, "other_proc", MatchTypeId::Proc, "b.rs2").len(),
        1,
        "the unsaved buffer is what must be indexed"
    );
    // Parser end-states are retained for open documents (Tasks 8/9).
    assert_eq!(
        world.docs.parser_states(&uri).map(<[_]>::len),
        Some(split_lines(B_RS2_EDITED).len())
    );
}

#[test]
fn rebuild_skips_files_that_are_not_monitored() {
    let fixture = Fixture::build();
    let mut world = fixture.scanned();
    let readme = fixture.write("README.md", "# not runescript\n");
    assert_eq!(rebuild_file(&readme, &mut world), None);
    assert_eq!(rebuild_file(&fixture.path("nope.rs2"), &mut world), None);
}

#[test]
fn deleting_a_file_removes_what_it_declared() {
    let fixture = Fixture::build();
    let mut world = fixture.scanned();
    let goblin = fixture.path("data/goblin.npc");

    let update = delete_file(&goblin, &mut world).expect("goblin.npc is monitored");
    assert_eq!(
        update.removed,
        vec![("goblin".to_string(), MatchTypeId::Npc)]
    );
    assert!(!world.project_files.exists("goblin.npc"));
    // npc.pack still references it, so the identifier survives without a
    // declaration (`identifierCache.ts:171-179`).
    let npc = world
        .caches
        .identifiers
        .get("goblin", MatchTypeId::Npc)
        .expect("still referenced by npc.pack");
    assert!(npc.declaration.is_none());
}

#[test]
fn creating_a_file_adds_it_to_the_project_files_and_indexes_it() {
    let fixture = Fixture::build();
    let mut world = fixture.scanned();
    let path = fixture.write("data/rat.npc", "[rat]\nname=Rat\n");

    let update = create_file(&path, &mut world).expect("indexed");
    assert_eq!(update.added, vec![("rat".to_string(), MatchTypeId::Npc)]);
    assert!(world.project_files.exists("rat.npc"));
    assert!(world.caches.identifiers.contains("rat", MatchTypeId::Npc));
}

// --------------------------------------------------------------------------
// observers
// --------------------------------------------------------------------------

#[derive(Default)]
struct Recorder {
    events: Mutex<Vec<String>>,
}

impl RebuildObserver for Recorder {
    fn on_file_matched(&self, path: &Path, matches: &[MatchResult], _cx: &RebuildContext<'_>) {
        self.events.lock().unwrap().push(format!(
            "matched {} ({})",
            file_name(path),
            matches.len()
        ));
    }

    fn on_declaration_added(&self, key: &IdentifierKey, _cx: &RebuildContext<'_>) {
        self.events.lock().unwrap().push(format!("+{}", key.0));
    }

    fn on_declaration_removed(&self, key: &IdentifierKey, _cx: &RebuildContext<'_>) {
        self.events.lock().unwrap().push(format!("-{}", key.0));
    }
}

#[test]
fn observers_see_the_second_pass_and_the_declaration_diff() {
    let fixture = Fixture::build();
    let recorder = Arc::new(Recorder::default());
    let mut world = World::new();
    world.roots = vec![fixture.root().to_path_buf()];
    world.observer = Some(recorder.clone());
    full_scan(fixture.root(), &mut world);

    let matched: Vec<String> = recorder
        .events
        .lock()
        .unwrap()
        .iter()
        .filter(|event| event.starts_with("matched"))
        .cloned()
        .collect();
    assert_eq!(
        matched.len(),
        6,
        "one diagnostics rebuild per file, on the second pass only: {matched:?}"
    );

    recorder.events.lock().unwrap().clear();
    fixture.write("scripts/a.rs2", &A_RS2.replace("other_proc", "third_proc"));
    rebuild_file(&fixture.path("scripts/a.rs2"), &mut world);
    let events = recorder.events.lock().unwrap().clone();
    assert!(events.iter().any(|e| e == "+third_proc"), "{events:?}");
    assert!(events.iter().any(|e| e == "-other_proc"), "{events:?}");
}
