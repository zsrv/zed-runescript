mod harness;

use std::time::Duration;

use harness::{Client, Fixture};

#[test]
fn initialize_roundtrip() {
    let fixture = Fixture::new().build();
    let mut client = Client::spawn();
    let result = client.initialize(fixture.root());

    let caps = result
        .get("capabilities")
        .unwrap_or_else(|| panic!("initialize result has no capabilities: {result}"));

    let hover = caps
        .get("hoverProvider")
        .unwrap_or_else(|| panic!("hoverProvider not advertised: {caps}"));
    assert!(
        !hover.is_null() && hover != &serde_json::Value::Bool(false),
        "hoverProvider must never be null/false (Z§B), got {hover}"
    );

    assert_eq!(
        result
            .get("serverInfo")
            .and_then(|i| i.get("name"))
            .and_then(|n| n.as_str()),
        Some("runescript-language-server"),
        "unexpected serverInfo in {result}"
    );

    client.shutdown();
}

/// Startup must register the file watchers and index the workspace, without
/// any `workspace/configuration` round-trip — Zed hands settings over in
/// `initializationOptions` (Z§B).
#[test]
fn startup_registers_watchers_and_scans_the_workspace() {
    let fixture = Fixture::new()
        .file(
            "engine.rs2",
            "[command,inv_add](inv $inv, obj $obj, int $count)(int)\n",
        )
        .file("script.pack", "0=inv_add\n")
        .file(
            "scripts/a.rs2",
            "[proc,a_proc](int $count)(int)\ninv_add(inv_bank, obj_bones, $count);\nreturn($count);\n",
        )
        .file(
            "scripts/b.rs2",
            "[proc,b_proc](int $n)(int)\nreturn(~a_proc($n));\n",
        )
        .file("data/goblin.npc", "[goblin]\nname=Goblin\n")
        .file("data/npc.pack", "0=goblin\n")
        .build();

    let mut client = Client::spawn();
    client.initialize(fixture.root());

    // The scan reports what it indexed; six monitored files is the whole
    // fixture.
    let log = client
        .wait_for(Duration::from_secs(2), |msg| {
            msg.get("method").and_then(|m| m.as_str()) == Some("window/logMessage")
                && msg
                    .pointer("/params/message")
                    .and_then(|m| m.as_str())
                    .is_some_and(|m| m.starts_with("workspace scan complete"))
        })
        .expect("the server must report a completed workspace scan within 2s");
    let message = log
        .pointer("/params/message")
        .and_then(|m| m.as_str())
        .unwrap_or_default();
    assert!(
        message.contains("6 files"),
        "expected all six monitored files to be scanned: {message}"
    );

    // The watchers were registered, with `.git/HEAD` among them. The
    // registration is sent independently of the scan, so wait for it rather
    // than assuming an order.
    let registration = client
        .wait_for(Duration::from_secs(2), |msg| {
            msg.get("method").and_then(|m| m.as_str()) == Some("client/registerCapability")
        })
        .expect("the server must register didChangeWatchedFiles");
    let registrations = registration
        .pointer("/params/registrations")
        .and_then(|r| r.as_array())
        .cloned()
        .unwrap_or_default();
    let watched = registrations
        .iter()
        .find(|r| r.get("method").and_then(|m| m.as_str()) == Some("workspace/didChangeWatchedFiles"))
        .unwrap_or_else(|| panic!("no watched-files registration in {registrations:?}"));
    let globs = watched
        .pointer("/registerOptions/watchers")
        .and_then(|w| w.as_array())
        .cloned()
        .unwrap_or_default();
    let patterns: Vec<&str> = globs
        .iter()
        .filter_map(|w| w.get("globPattern").and_then(|g| g.as_str()))
        .collect();
    assert!(
        patterns.iter().any(|p| p.contains("rs2") && p.contains("pack")),
        "{patterns:?}"
    );
    // The `.git/HEAD` watch is an absolute path rooted at the workspace
    // folder: an unrooted `**/.git/HEAD` could never fire in Zed, which hides
    // `.git` from the worktree scan that unrooted globs match against.
    let expected_head = format!("{}/.git/HEAD", fixture.root().display());
    assert!(
        patterns.contains(&expected_head.as_str()),
        "expected {expected_head} in {patterns:?}"
    );

    // No `workspace/configuration` request: settings come from
    // `initializationOptions`.
    assert!(
        !client
            .buffered()
            .iter()
            .any(|msg| msg.get("method").and_then(|m| m.as_str())
                == Some("workspace/configuration")),
        "the server must not pull configuration"
    );

    // An edit after the scan must not upset it (the debounced rebuild runs
    // 150ms later, on a file the scan already indexed).
    let path = fixture.path("scripts/b.rs2");
    let text = std::fs::read_to_string(&path).expect("read fixture");
    let uri = client.open(&path, &text, "runescript");
    client.change(&uri, 2, "[proc,b_proc](int $n)(int)\nreturn(~a_proc($n));\n~a_proc(1);\n");
    assert!(
        client
            .wait_for_notification("window/showMessage", Duration::from_millis(400))
            .is_none(),
        "server reported an error after the scan"
    );

    let stderr = client.stderr();
    assert!(!stderr.contains("panicked"), "server panicked:\n{stderr}");
    client.shutdown();
}

/// A watched-file change outside any open buffer must be picked up.
#[test]
fn watched_file_change_is_rebuilt() {
    let fixture = Fixture::new()
        .file("engine.rs2", "[command,inv_add](int $count)(int)\n")
        .file("script.pack", "0=inv_add\n")
        .file("scripts/a.rs2", "[proc,a_proc](int $count)(int)\nreturn($count);\n")
        .build();
    let mut client = Client::spawn();
    client.initialize(fixture.root());
    client
        .wait_for(Duration::from_secs(2), |msg| {
            msg.pointer("/params/message")
                .and_then(|m| m.as_str())
                .is_some_and(|m| m.starts_with("workspace scan complete"))
        })
        .expect("scan completed");

    let created = fixture.write(
        "scripts/c.rs2",
        "[proc,c_proc](int $n)(int)\nreturn(~a_proc($n));\n",
    );
    client.notify(
        "workspace/didChangeWatchedFiles",
        serde_json::json!({
            "changes": [{ "uri": harness::path_to_uri(&created), "type": 1 }]
        }),
    );

    // A `.git/HEAD` write triggers a whole rescan, which is the strongest
    // observable signal that the watched-file path is wired up.
    let head = fixture.write(".git/HEAD", "ref: refs/heads/other\n");
    client.notify(
        "workspace/didChangeWatchedFiles",
        serde_json::json!({
            "changes": [{ "uri": harness::path_to_uri(&head), "type": 2 }]
        }),
    );
    let log = client
        .wait_for(Duration::from_secs(2), |msg| {
            msg.pointer("/params/message")
                .and_then(|m| m.as_str())
                .is_some_and(|m| m.starts_with("git branch changed"))
        })
        .expect("a .git/HEAD change must trigger a rescan");
    let message = log
        .pointer("/params/message")
        .and_then(|m| m.as_str())
        .unwrap_or_default();
    assert!(
        message.contains("4 files"),
        "the rescan must see the file the watcher reported: {message}"
    );

    let stderr = client.stderr();
    assert!(!stderr.contains("panicked"), "server panicked:\n{stderr}");
    client.shutdown();
}

// --------------------------------------------------------------------------
// Task 7 — hover, definition, references over the wire
// --------------------------------------------------------------------------

const ENGINE_RS2: &str = "\
[command,inv_add](inv $inv, obj $obj, int $count)(int)
[command,npc_add](npc $npc, coord $coord, int $duration)(int)
[command,mes](string $text)
";
const A_RS2: &str = "\
// desc: Does a thing
[proc,a_proc](int $count)(int)
inv_add(inv_bank, obj_bones, $count);
return($count);
";
/// The reference to `a_proc` sits behind two two-byte characters, so its
/// UTF-16 column is two below its byte column — which is the whole point.
const B_RS2: &str = "\
[proc,b_proc](int $n)(int)
mes(\"héllü\"); return(~a_proc($n));
";
/// Still unopened when references are asked for, so its location is the one
/// the server has to read from disk — after the world lock has been dropped.
const C_RS2: &str = "\
[proc,spawn_goblin]()
npc_add(goblin, 0_50_50_0_0, 100);
mes(\"héllü\"); ~a_proc(1);
";
const GOBLIN_NPC: &str = "\
[goblin]
name=Goblin
desc=An ugly goblin.
category=goblin_cat
vislevel=2
";

/// The UTF-16 position of `needle` on `line` — a position as a client would
/// compute it, not as the server would like it.
fn position_of(text: &str, line: u32, needle: &str) -> serde_json::Value {
    let line_text = text.lines().nth(line as usize).expect("line exists");
    let byte = line_text.find(needle).expect("needle on that line");
    serde_json::json!({
        "line": line,
        "character": line_text[..byte].encode_utf16().count(),
    })
}

fn text_position(uri: &str, position: serde_json::Value) -> serde_json::Value {
    serde_json::json!({ "textDocument": { "uri": uri }, "position": position })
}

/// Hover, retried until the `didOpen` that made the document active has been
/// processed — notifications and requests are handled concurrently, so the
/// first hover after an open may legitimately arrive too early.
fn hover_at(client: &mut Client, uri: &str, position: serde_json::Value) -> serde_json::Value {
    for _ in 0..40 {
        let result = client.request("textDocument/hover", text_position(uri, position.clone()));
        if !result.is_null() {
            return result;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("no hover at {position} of {uri}");
}

#[test]
fn hover_definition_and_references_over_the_wire() {
    let fixture = Fixture::new()
        .file("engine.rs2", ENGINE_RS2)
        .file("script.pack", "0=inv_add\n1=npc_add\n2=mes\n")
        .file("scripts/a.rs2", A_RS2)
        .file("scripts/b.rs2", B_RS2)
        .file("scripts/c.rs2", C_RS2)
        .file("data/goblin.npc", GOBLIN_NPC)
        .file("data/npc.pack", "0=goblin\n")
        .build();
    let mut client = Client::spawn();
    client.initialize(fixture.root());
    client
        .wait_for(Duration::from_secs(5), |msg| {
            msg.pointer("/params/message")
                .and_then(|m| m.as_str())
                .is_some_and(|m| m.starts_with("workspace scan complete"))
        })
        .expect("scan completed");

    let b = client.open(&fixture.path("scripts/b.rs2"), B_RS2, "runescript");
    let reference = position_of(B_RS2, 1, "a_proc");

    // Hover a proc reference: the title, the `// desc:` line and the signature
    // fences, exactly as `markdownUtils.ts` builds them.
    let hover = hover_at(&mut client, &b, reference.clone());
    let markdown = hover
        .pointer("/contents/value")
        .and_then(|v| v.as_str())
        .unwrap_or_else(|| panic!("hover has no markdown: {hover}"));
    assert!(markdown.contains("<b>PROC</b>&ensp;a_proc"), "{markdown}");
    assert!(markdown.contains("<i>Does a thing</i>"), "{markdown}");
    assert!(
        markdown.contains("```runescript\nparams: int $count\n```"),
        "{markdown}"
    );
    assert!(
        markdown.contains("```runescript\nreturns: int\n```"),
        "{markdown}"
    );

    // A noop match (KEYWORD) has no hover at all.
    let keyword = client.request(
        "textDocument/hover",
        text_position(&b, position_of(B_RS2, 1, "return")),
    );
    assert!(keyword.is_null(), "a keyword must not hover: {keyword}");

    // Go to definition: from b.rs2's reference to a.rs2's declaration, with
    // UTF-16 columns on both ends.
    let definition = client.request(
        "textDocument/definition",
        text_position(&b, reference.clone()),
    );
    assert_eq!(
        definition.get("uri").and_then(|u| u.as_str()),
        Some(fixture.uri("scripts/a.rs2").as_str()),
        "{definition}"
    );
    assert_eq!(
        definition.pointer("/range/start"),
        Some(&position_of(A_RS2, 1, "a_proc")),
        "{definition}"
    );
    assert_eq!(
        definition
            .pointer("/range/end/character")
            .and_then(|c| c.as_u64()),
        Some(12),
        "the range ends one past the word: {definition}"
    );

    // Find references: the declaration in a.rs2 and the use in b.rs2.
    let references = client.request(
        "textDocument/references",
        serde_json::json!({
            "textDocument": { "uri": b },
            "position": reference,
            "context": { "includeDeclaration": true },
        }),
    );
    let found = references
        .as_array()
        .unwrap_or_else(|| panic!("references must be a list: {references}"));
    assert_eq!(found.len(), 3, "{references}");
    assert_eq!(
        found[0].get("uri").and_then(|u| u.as_str()),
        Some(fixture.uri("scripts/a.rs2").as_str())
    );
    assert_eq!(
        found[1].get("uri").and_then(|u| u.as_str()),
        Some(fixture.uri("scripts/b.rs2").as_str())
    );
    assert_eq!(
        found[2].get("uri").and_then(|u| u.as_str()),
        Some(fixture.uri("scripts/c.rs2").as_str())
    );
    // Both are reported in UTF-16 columns, two below their byte columns — the
    // two-byte `é` and `ü` before them. b.rs2 is open, so its lines came from
    // the buffer under the lock; c.rs2 is not, so the server read it *after*
    // dropping the lock and converted it there.
    assert_eq!(
        found[1].pointer("/range/start"),
        Some(&position_of(B_RS2, 1, "a_proc"))
    );
    assert_eq!(
        found[2].pointer("/range/start"),
        Some(&position_of(C_RS2, 2, "a_proc"))
    );

    // A config reference's code block is filtered by the match type's
    // configInclusions: name/desc/category survive, `vislevel` does not.
    let c = client.open(&fixture.path("scripts/c.rs2"), C_RS2, "runescript");
    let hover = hover_at(&mut client, &c, position_of(C_RS2, 1, "goblin"));
    let markdown = hover
        .pointer("/contents/value")
        .and_then(|v| v.as_str())
        .unwrap_or_else(|| panic!("hover has no markdown: {hover}"));
    assert_eq!(
        markdown,
        "<b>NPC</b>&ensp;goblin [0]\
         \n```npcconfig\nname=Goblin\ndesc=An ugly goblin.\ncategory=goblin_cat\n```\n",
        "{markdown}"
    );

    let stderr = client.stderr();
    assert!(!stderr.contains("panicked"), "server panicked:\n{stderr}");
    client.shutdown();
}

#[test]
fn did_open_no_crash() {
    let fixture = Fixture::new()
        .file("engine.rs2", "[command,inv_add](inv $inv, obj $obj, int $count)(int)\n")
        .file("script.pack", "0=inv_add\n")
        .build();
    let mut client = Client::spawn();
    client.initialize(fixture.root());

    let path = fixture.path("engine.rs2");
    let text = std::fs::read_to_string(&path).expect("read fixture");
    let uri = client.open(&path, &text, "runescript");

    // The server must still be answering after didOpen.
    client.change(&uri, 2, "[proc,foo]\n~bar;\n");
    client.close(&uri);

    let stderr = client.stderr();
    assert!(
        !stderr.contains("panicked"),
        "server panicked on didOpen:\n{stderr}"
    );
    assert!(
        client
            .wait_for_notification("window/showMessage", Duration::from_millis(50))
            .is_none(),
        "server reported an error message during didOpen"
    );

    client.shutdown();
}

/// The mandatory Task 8 case: a warning is published for `b.rs2`, a file
/// declaring the missing proc appears, and the *second* `publishDiagnostics`
/// for `b.rs2` is empty — without `b.rs2` ever being re-matched.
#[test]
fn a_new_declaration_retracts_a_published_diagnostic() {
    let fixture = Fixture::new()
        .file(
            "engine.rs2",
            "[command,inv_add](inv $inv, obj $obj, int $count)(int)\n",
        )
        .file("script.pack", "0=inv_add\n")
        .file(
            "scripts/b.rs2",
            "[proc,b_proc](int $n)(int)\nreturn(~missing_proc($n));\n",
        )
        .build();

    let mut client = Client::spawn();
    client.initialize(fixture.root());
    let b_uri = harness::path_to_uri(&fixture.path("scripts/b.rs2"));

    let first = wait_for_diagnostics(&mut client, &b_uri)
        .unwrap_or_else(|| panic!("no diagnostics published for b.rs2"));
    assert_eq!(first.len(), 1, "{first:?}");
    assert_eq!(
        first[0].get("message").and_then(|m| m.as_str()),
        Some("Unknown proc: missing_proc")
    );
    assert_eq!(first[0].get("severity").and_then(|s| s.as_i64()), Some(2));
    assert_eq!(
        first[0].get("source").and_then(|s| s.as_str()),
        Some("runescript")
    );
    assert_eq!(
        first[0].pointer("/range/start"),
        Some(&serde_json::json!({ "line": 1, "character": 8 }))
    );
    assert_eq!(
        first[0].pointer("/range/end"),
        Some(&serde_json::json!({ "line": 1, "character": 20 })),
        "the end column is the word's end + 1"
    );

    // The declaration appears on disk and the client reports the creation.
    let a = fixture.write(
        "scripts/a.rs2",
        "[proc,missing_proc](int $n)(int)\nreturn($n);\n",
    );
    client.notify(
        "workspace/didChangeWatchedFiles",
        serde_json::json!({
            "changes": [{ "uri": harness::path_to_uri(&a), "type": 1 }]
        }),
    );

    let second = wait_for_diagnostics(&mut client, &b_uri)
        .unwrap_or_else(|| panic!("b.rs2 was not republished after the declaration appeared"));
    assert!(
        second.is_empty(),
        "the warning must be retracted, got {second:?}"
    );

    let stderr = client.stderr();
    assert!(!stderr.contains("panicked"), "server panicked:\n{stderr}");
    client.shutdown();
}

/// The next `textDocument/publishDiagnostics` naming `uri`.
fn wait_for_diagnostics(client: &mut Client, uri: &str) -> Option<Vec<serde_json::Value>> {
    let uri = uri.to_string();
    let message = client.wait_for(Duration::from_secs(5), move |msg| {
        msg.get("method").and_then(|m| m.as_str()) == Some("textDocument/publishDiagnostics")
            && msg.pointer("/params/uri").and_then(|u| u.as_str()) == Some(uri.as_str())
    })?;
    Some(
        message
            .pointer("/params/diagnostics")
            .and_then(|d| d.as_array())
            .cloned()
            .unwrap_or_default(),
    )
}
