mod harness;

use std::time::Duration;

use harness::{Client, Fixture};

#[test]
fn initialize_roundtrip() {
    let fixture = Fixture::builder().build();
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
    let fixture = Fixture::builder()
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
        .find(|r| {
            r.get("method").and_then(|m| m.as_str()) == Some("workspace/didChangeWatchedFiles")
        })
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
        patterns
            .iter()
            .any(|p| p.contains("rs2") && p.contains("pack")),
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
        !client.buffered().iter().any(
            |msg| msg.get("method").and_then(|m| m.as_str()) == Some("workspace/configuration")
        ),
        "the server must not pull configuration"
    );

    // An edit after the scan must not upset it (the debounced rebuild runs
    // 150ms later, on a file the scan already indexed).
    let path = fixture.path("scripts/b.rs2");
    let text = std::fs::read_to_string(&path).expect("read fixture");
    let uri = client.open(&path, &text, "runescript");
    client.change(
        &uri,
        2,
        "[proc,b_proc](int $n)(int)\nreturn(~a_proc($n));\n~a_proc(1);\n",
    );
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
    let fixture = Fixture::builder()
        .file("engine.rs2", "[command,inv_add](int $count)(int)\n")
        .file("script.pack", "0=inv_add\n")
        .file(
            "scripts/a.rs2",
            "[proc,a_proc](int $count)(int)\nreturn($count);\n",
        )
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
    let fixture = Fixture::builder()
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
    assert!(markdown.contains("**PROC**\u{2002}a_proc"), "{markdown}");
    assert!(markdown.contains("*Does a thing*"), "{markdown}");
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
        "**NPC**\u{2002}goblin [0]\
         \n```npcconfig\nname=Goblin\ndesc=An ugly goblin.\ncategory=goblin_cat\n```\n",
        "{markdown}"
    );

    let stderr = client.stderr();
    assert!(!stderr.contains("panicked"), "server panicked:\n{stderr}");
    client.shutdown();
}

/// **The user's exact scenario, over the wire.**
///
/// Two tabs open; the user goes back to the first one and hovers. LSP has no
/// "the user switched tabs" notification, so nothing since the second
/// `didOpen` has told the server which file is in front of the user — and the
/// server used to answer nothing at all for the first file until it was edited
/// or reopened. The request itself is the signal.
#[test]
fn hovering_the_first_of_two_open_files_answers() {
    let fixture = Fixture::builder()
        .file("engine.rs2", ENGINE_RS2)
        .file("script.pack", "0=inv_add\n1=npc_add\n2=mes\n")
        .file("scripts/a.rs2", A_RS2)
        .file("scripts/b.rs2", B_RS2)
        .build();
    let mut client = Client::spawn();
    client.initialize(fixture.root());
    await_scan(&mut client);

    // Two tabs, in order. `b.rs2` is the last document the client named.
    let a = client.open(&fixture.path("scripts/a.rs2"), A_RS2, "runescript");
    let _b = client.open(&fixture.path("scripts/b.rs2"), B_RS2, "runescript");

    // Back to the first tab. The server processes one message at a time, so
    // both opens are done; nothing but this request says which file is live.
    let hover = client.request(
        "textDocument/hover",
        text_position(&a, position_of(A_RS2, 2, "inv_add")),
    );
    let markdown = hover
        .pointer("/contents/value")
        .and_then(|v| v.as_str())
        .unwrap_or_else(|| panic!("no hover in the tab the user returned to: {hover}"));
    assert!(
        markdown.contains("**COMMAND**\u{2002}inv_add"),
        "{markdown}"
    );

    // Whole-file features come back with it.
    let tokens = client.request(
        "textDocument/semanticTokens/full",
        serde_json::json!({ "textDocument": { "uri": a } }),
    );
    let data = tokens
        .pointer("/data")
        .and_then(|d| d.as_array())
        .unwrap_or_else(|| panic!("no semantic tokens: {tokens}"));
    assert!(!data.is_empty(), "the returned-to tab must be highlighted");

    let stderr = client.stderr();
    assert!(!stderr.contains("panicked"), "server panicked:\n{stderr}");
    client.shutdown();
}

#[test]
fn did_open_no_crash() {
    let fixture = Fixture::builder()
        .file(
            "engine.rs2",
            "[command,inv_add](inv $inv, obj $obj, int $count)(int)\n",
        )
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
    let fixture = Fixture::builder()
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

// ---------------------------------------------------------------------------
// Task 9 — completion and signature help
// ---------------------------------------------------------------------------

const TYPING_RS2: &str = "[proc,typing]()\n~\n[\n";
const CALL_RS2: &str = "[proc,caller]()\n~do_thing(1, 2);\nnoop_cmd();\n[proc,]\n";
const TYPING_NPC: &str = "[goblin]\nname=Goblin\nattackanim=human_punch\natt\n";
const TYPING_INV: &str = "[bank]\nstock1=\n";
const SIGNATURE_INV: &str = "[vault]\nstock1=bones,\n";

/// The fixture both Task 9 e2e tests index.
fn task9_fixture() -> Fixture {
    Fixture::builder()
        .file(
            "engine.rs2",
            "[command,inv_add](inv $inv, obj $obj, int $count)(int)\n[command,noop_cmd]()\n",
        )
        .file("script.pack", "0=inv_add\n1=noop_cmd\n")
        .file(
            "scripts/a.rs2",
            "[proc,do_thing](int $count)(int)\nreturn($count);\n",
        )
        .file("scripts/typing.rs2", TYPING_RS2)
        .file("scripts/call.rs2", CALL_RS2)
        .file("data/bones.obj", "[bones]\nname=Bones\n")
        .file("data/obj.pack", "0=bones\n")
        .file("data/goblin.npc", TYPING_NPC)
        .file("data/npc.pack", "0=goblin\n")
        .file("data/bank.inv", TYPING_INV)
        .file("data/vault.inv", SIGNATURE_INV)
        .file("data/inv.pack", "0=bank\n1=vault\n")
        .file("defs.constant", "^max_hp = 99\n")
        .build()
}

fn await_scan(client: &mut Client) {
    client
        .wait_for(Duration::from_secs(10), |msg| {
            msg.pointer("/params/message")
                .and_then(|m| m.as_str())
                .is_some_and(|m| m.starts_with("workspace scan complete"))
        })
        .expect("the workspace scan must complete");
}

/// The UTF-16 position just after `needle` on `line`.
fn position_after(text: &str, line: u32, needle: &str) -> serde_json::Value {
    let line_text = text.lines().nth(line as usize).expect("line exists");
    let byte = line_text.find(needle).expect("needle on that line") + needle.len();
    serde_json::json!({
        "line": line,
        "character": line_text[..byte].encode_utf16().count(),
    })
}

/// `textDocument/completion`, retried until the `didOpen` that made the
/// document active has been processed.
fn completion_labels(
    client: &mut Client,
    uri: &str,
    position: serde_json::Value,
    trigger: Option<&str>,
) -> Vec<String> {
    let context = match trigger {
        Some(character) => serde_json::json!({ "triggerKind": 2, "triggerCharacter": character }),
        None => serde_json::json!({ "triggerKind": 1 }),
    };
    for _ in 0..40 {
        let result = client.request(
            "textDocument/completion",
            serde_json::json!({
                "textDocument": { "uri": uri },
                "position": position,
                "context": context,
            }),
        );
        let items = match &result {
            serde_json::Value::Array(items) => items.clone(),
            serde_json::Value::Object(map) => map
                .get("items")
                .and_then(|items| items.as_array())
                .cloned()
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        if !items.is_empty() {
            return items
                .iter()
                .filter_map(|item| item.get("label").and_then(|l| l.as_str()))
                .map(str::to_string)
                .collect();
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("no completion items at {position} of {uri}");
}

/// `textDocument/signatureHelp`, retried the same way. Zed sends no context
/// (Z§B), so neither does this.
fn signature_at(client: &mut Client, uri: &str, position: serde_json::Value) -> serde_json::Value {
    for _ in 0..40 {
        let result = client.request(
            "textDocument/signatureHelp",
            serde_json::json!({
                "textDocument": { "uri": uri },
                "position": position,
            }),
        );
        if !result.is_null() {
            return result;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("no signature help at {position} of {uri}");
}

#[test]
fn completion_over_the_wire() {
    let fixture = task9_fixture();
    let mut client = Client::spawn();
    client.initialize(fixture.root());
    await_scan(&mut client);

    // `~` in a script offers every proc.
    let typing = client.open(
        &fixture.path("scripts/typing.rs2"),
        TYPING_RS2,
        "runescript",
    );
    let labels = completion_labels(
        &mut client,
        &typing,
        position_after(TYPING_RS2, 1, "~"),
        Some("~"),
    );
    assert!(
        labels.contains(&"do_thing".to_string()),
        "`~` must offer the PROC trie: {labels:?}"
    );

    // `[` at the start of a script line offers the trigger names.
    let labels = completion_labels(
        &mut client,
        &typing,
        position_after(TYPING_RS2, 2, "["),
        Some("["),
    );
    for expected in ["proc", "command", "opheld1"] {
        assert!(
            labels.contains(&expected.to_string()),
            "`[` must offer the trigger names, missing {expected}: {labels:?}"
        );
    }
    client.close(&typing);

    // A partially typed config key offers every observed key.
    let npc = client.open(&fixture.path("data/goblin.npc"), TYPING_NPC, "npcconfig");
    let labels = completion_labels(
        &mut client,
        &npc,
        position_after(TYPING_NPC, 3, "att"),
        None,
    );
    assert!(
        labels.contains(&"attackanim".to_string()),
        "the CONFIG_KEY default offers the observed keys: {labels:?}"
    );
    client.close(&npc);

    // `stock1=` in an inv takes an obj.
    let inv = client.open(&fixture.path("data/bank.inv"), TYPING_INV, "invconfig");
    let labels = completion_labels(
        &mut client,
        &inv,
        position_after(TYPING_INV, 1, "stock1="),
        Some("="),
    );
    assert!(
        labels.contains(&"bones".to_string()),
        "`stock1=` completes objs: {labels:?}"
    );

    let stderr = client.stderr();
    assert!(!stderr.contains("panicked"), "server panicked:\n{stderr}");
    client.shutdown();
}

#[test]
fn signature_help_over_the_wire() {
    let fixture = task9_fixture();
    let mut client = Client::spawn();
    client.initialize(fixture.root());
    await_scan(&mut client);

    let call = client.open(&fixture.path("scripts/call.rs2"), CALL_RS2, "runescript");

    let help = signature_at(
        &mut client,
        &call,
        position_after(CALL_RS2, 1, "~do_thing("),
    );
    assert_eq!(
        help.pointer("/signatures/0/label").and_then(|l| l.as_str()),
        Some("do_thing(int $count): int"),
        "{help}"
    );
    assert_eq!(
        help.pointer("/signatures/0/activeParameter")
            .and_then(|p| p.as_u64()),
        Some(0),
        "{help}"
    );

    let help = signature_at(
        &mut client,
        &call,
        position_after(CALL_RS2, 1, "~do_thing(1,"),
    );
    assert_eq!(
        help.pointer("/signatures/0/activeParameter")
            .and_then(|p| p.as_u64()),
        Some(1),
        "after a comma the next parameter is active: {help}"
    );

    let help = signature_at(&mut client, &call, position_after(CALL_RS2, 2, "noop_cmd("));
    assert_eq!(
        help.pointer("/signatures/0/label").and_then(|l| l.as_str()),
        Some("COMMAND noop_cmd has no parameters, remove the parenthesis"),
        "{help}"
    );

    let help = signature_at(&mut client, &call, position_after(CALL_RS2, 3, "[proc,"));
    assert_eq!(
        help.pointer("/signatures/0/label").and_then(|l| l.as_str()),
        Some("script [proc,script_name]"),
        "{help}"
    );
    client.close(&call);

    // Config: the key's own signature, with numeric parameter offsets.
    let inv = client.open(&fixture.path("data/vault.inv"), SIGNATURE_INV, "invconfig");
    let help = signature_at(
        &mut client,
        &inv,
        position_after(SIGNATURE_INV, 1, "stock1=bones,"),
    );
    assert_eq!(
        help.pointer("/signatures/0/label").and_then(|l| l.as_str()),
        Some("stock1=obj,int,int"),
        "{help}"
    );
    assert_eq!(
        help.pointer("/signatures/0/parameters/0/label"),
        Some(&serde_json::json!([7, 10])),
        "{help}"
    );
    assert_eq!(
        help.pointer("/signatures/0/activeParameter")
            .and_then(|p| p.as_u64()),
        Some(1),
        "{help}"
    );

    let stderr = client.stderr();
    assert!(!stderr.contains("panicked"), "server panicked:\n{stderr}");
    client.shutdown();
}

// ---------------------------------------------------------------------------
// Task 10 — rename, file renames and willRenameFiles (V§8, Z§B)
// ---------------------------------------------------------------------------

const RENAME_ENGINE_RS2: &str = "\
[command,sound_synth](synth $synth, int $loops, int $delay)
[command,midi_song](midi $midi)
";
const RENAME_A_RS2: &str = "[proc,a_proc](int $count)(int)\nreturn($count);\n";
const RENAME_B_RS2: &str = "\
[proc,b_proc](int $n)(int)
sound_synth(fanfare, 1, 0);
midi_song(jingle);
return(~a_proc($n));
";

fn rename_fixture() -> Fixture {
    Fixture::builder()
        .file("engine.rs2", RENAME_ENGINE_RS2)
        .file("script.pack", "0=sound_synth\n1=midi_song\n")
        .file("scripts/a.rs2", RENAME_A_RS2)
        .file("scripts/b.rs2", RENAME_B_RS2)
        .file("data/fanfare.synth", "")
        .file("data/jingle.mid", "")
        .build()
}

#[test]
fn rename_over_the_wire() {
    let fixture = rename_fixture();
    let mut client = Client::spawn();
    client.initialize(fixture.root());
    await_scan(&mut client);
    let b = client.open(&fixture.path("scripts/b.rs2"), RENAME_B_RS2, "runescript");

    // prepareRename answers with the word range and the normalized word.
    let prepared = client.request(
        "textDocument/prepareRename",
        text_position(&b, position_of(RENAME_B_RS2, 3, "a_proc")),
    );
    assert_eq!(
        prepared.get("placeholder").and_then(|p| p.as_str()),
        Some("a_proc"),
        "{prepared}"
    );
    assert_eq!(
        prepared.pointer("/range/start"),
        Some(&position_of(RENAME_B_RS2, 3, "a_proc")),
        "{prepared}"
    );

    // A COMMAND is refused, with the reference's message verbatim.
    let refused = client.request_raw(
        "textDocument/prepareRename",
        text_position(&b, position_of(RENAME_B_RS2, 1, "sound_synth")),
    );
    assert_eq!(
        refused.pointer("/error/message").and_then(|m| m.as_str()),
        Some("COMMAND renaming not supported"),
        "{refused}"
    );

    // A proc rename: text edits in both files, no resource operations.
    let edit = client.request(
        "textDocument/rename",
        serde_json::json!({
            "textDocument": { "uri": b },
            "position": position_of(RENAME_B_RS2, 3, "a_proc"),
            "newName": "c_proc",
        }),
    );
    let changes = edit
        .get("documentChanges")
        .and_then(|c| c.as_array())
        .unwrap_or_else(|| panic!("rename must answer with documentChanges: {edit}"));
    assert_eq!(changes.len(), 2, "{edit}");
    assert_eq!(
        changes[0]
            .pointer("/textDocument/uri")
            .and_then(|u| u.as_str()),
        Some(fixture.uri("scripts/a.rs2").as_str()),
        "{edit}"
    );
    assert_eq!(
        changes[0]
            .pointer("/edits/0/newText")
            .and_then(|t| t.as_str()),
        Some("c_proc"),
        "{edit}"
    );

    // A synth rename carries the file rename as a resource operation, after
    // every text edit (Zed applies documentChanges in order).
    let edit = client.request(
        "textDocument/rename",
        serde_json::json!({
            "textDocument": { "uri": b },
            "position": position_of(RENAME_B_RS2, 1, "fanfare"),
            "newName": "victory",
        }),
    );
    let changes = edit
        .get("documentChanges")
        .and_then(|c| c.as_array())
        .unwrap_or_else(|| panic!("rename must answer with documentChanges: {edit}"));
    assert_eq!(changes.len(), 2, "{edit}");
    assert!(changes[0].get("textDocument").is_some(), "{edit}");
    assert_eq!(
        changes[1].get("kind").and_then(|k| k.as_str()),
        Some("rename"),
        "{edit}"
    );
    assert_eq!(
        changes[1].get("oldUri").and_then(|u| u.as_str()),
        Some(fixture.uri("data/fanfare.synth").as_str()),
        "{edit}"
    );
    assert_eq!(
        changes[1].get("newUri").and_then(|u| u.as_str()),
        Some(fixture.uri("data/victory.synth").as_str()),
        "{edit}"
    );

    // willRenameFiles: the client is moving the file itself, so the answer is
    // the reference rewrites only.
    let edit = client.request(
        "workspace/willRenameFiles",
        serde_json::json!({
            "files": [{
                "oldUri": fixture.uri("data/jingle.mid"),
                "newUri": fixture.uri("data/chime.mid"),
            }],
        }),
    );
    let changes = edit
        .get("documentChanges")
        .and_then(|c| c.as_array())
        .unwrap_or_else(|| panic!("willRenameFiles must answer with documentChanges: {edit}"));
    assert_eq!(changes.len(), 1, "{edit}");
    assert_eq!(
        changes[0]
            .pointer("/textDocument/uri")
            .and_then(|u| u.as_str()),
        Some(b.as_str()),
        "{edit}"
    );
    assert_eq!(
        changes[0]
            .pointer("/edits/0/newText")
            .and_then(|t| t.as_str()),
        Some("chime"),
        "{edit}"
    );
    assert_eq!(
        changes[0].pointer("/edits/0/range/start"),
        Some(&position_of(RENAME_B_RS2, 2, "jingle")),
        "{edit}"
    );

    let stderr = client.stderr();
    assert!(!stderr.contains("panicked"), "server panicked:\n{stderr}");
    client.shutdown();
}

// ---------------------------------------------------------------------------
// Task 11 — jm2 maps
// ---------------------------------------------------------------------------

const M50_50_JM2: &str = "\
==== MAP ====
0 0 0 : h0 f1 u2 o3;1;2
==== LOC ====
0 10 20 : 123 10 2
0 11 21 : 4 22
==== NPC ====
0 12 22 : 7
";

/// Deliberately **without** a `jm2.pack`: no real content tree has one, and
/// the map hover/definition branch no longer asks for it (controller ruling —
/// see `features::hover::hover`).
fn map_fixture() -> Fixture {
    Fixture::builder()
        .file("data/loc.pack", "4=willow_tree\n")
        .file("data/willow_tree.loc", "[willow_tree]\nname=Willow tree\n")
        .file("data/npc.pack", "7=goblin\n")
        .file("data/goblin.npc", "[goblin]\nname=Goblin\n")
        .file("data/flo.pack", "2=grass\n3=water\n")
        .file("data/grass.flo", "[grass]\ncolour=0x1234\n")
        .file("data/water.flo", "[water]\ncolour=0x4321\n")
        .file("maps/m50_50.jm2", M50_50_JM2)
        .build()
}

/// The whole jm2 surface over the wire: the code lens, the command it carries,
/// the `window/showDocument` the command produces, hover, definition, and the
/// `map`-sourced diagnostic.
#[test]
fn map_code_lens_command_and_hover_over_the_wire() {
    let fixture = map_fixture();
    let mut client = Client::spawn();
    client.initialize(fixture.root());
    await_scan(&mut client);
    let uri = client.open(&fixture.path("maps/m50_50.jm2"), M50_50_JM2, "jm2");

    // The unknown LOC id is published under source `map`.
    let diagnostics = wait_for_diagnostics(&mut client, &uri).expect("map diagnostics");
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(
        diagnostics[0].get("message").and_then(|m| m.as_str()),
        Some("LOC id 123 not found"),
        "{diagnostics:?}"
    );
    assert_eq!(
        diagnostics[0].get("source").and_then(|s| s.as_str()),
        Some("map"),
        "{diagnostics:?}"
    );

    // The section lenses, cyclic and ending in "Return to top".
    let lenses = client.request(
        "textDocument/codeLens",
        serde_json::json!({ "textDocument": { "uri": uri } }),
    );
    let lenses = lenses
        .as_array()
        .unwrap_or_else(|| panic!("codeLens must answer with an array: {lenses}"));
    let titles: Vec<&str> = lenses
        .iter()
        .filter_map(|lens| lens.pointer("/command/title").and_then(|t| t.as_str()))
        .collect();
    assert_eq!(
        titles,
        vec![
            "Jump to LOC section (line 3)",
            "Jump to NPC section (line 6)",
            "Return to top",
        ],
        "{lenses:?}"
    );
    assert_eq!(
        lenses[0]
            .pointer("/command/command")
            .and_then(|c| c.as_str()),
        Some("runescript.jumpToMapSection"),
        "{lenses:?}"
    );
    let arguments = lenses[0]
        .pointer("/command/arguments")
        .and_then(|a| a.as_array())
        .cloned()
        .unwrap_or_else(|| panic!("the lens must carry [uri, line]: {lenses:?}"));
    assert_eq!(arguments[0].as_str(), Some(uri.as_str()));
    assert_eq!(arguments[1].as_u64(), Some(2));

    // Executing it asks the client to reveal that line — LSP-native
    // navigation, which needs no client-side command support.
    client.request(
        "workspace/executeCommand",
        serde_json::json!({
            "command": "runescript.jumpToMapSection",
            "arguments": arguments,
        }),
    );
    // `wait_for`, not a scan of what is already buffered: the request is
    // detached (it must never be awaited from inside the single message slot),
    // so it may leave the server after the command's own response does.
    let shown = client
        .wait_for(Duration::from_secs(2), |msg| {
            msg.get("method").and_then(|m| m.as_str()) == Some("window/showDocument")
        })
        .unwrap_or_else(|| {
            panic!(
                "executeCommand must send window/showDocument: {:?}",
                client.buffered()
            )
        });
    assert_eq!(
        shown.pointer("/params/uri").and_then(|u| u.as_str()),
        Some(uri.as_str()),
        "{shown}"
    );
    assert_eq!(
        shown
            .pointer("/params/selection/start/line")
            .and_then(|l| l.as_u64()),
        Some(2),
        "{shown}"
    );
    assert_eq!(
        shown.pointer("/params/takeFocus").and_then(|t| t.as_bool()),
        Some(true),
        "{shown}"
    );

    // Hover and definition, on the id column of `0 11 21 : 4 22`.
    let position = serde_json::json!({ "line": 4, "character": 10 });
    let hover = hover_at(&mut client, &uri, position.clone());
    let value = hover
        .pointer("/contents/value")
        .and_then(|v| v.as_str())
        .unwrap_or_else(|| panic!("hover over a map id: {hover}"));
    assert!(
        value.starts_with("**LOC**\u{2002}willow_tree [4]"),
        "{value}"
    );

    let definition = client.request("textDocument/definition", text_position(&uri, position));
    assert_eq!(
        definition.get("uri").and_then(|u| u.as_str()),
        Some(fixture.uri("data/willow_tree.loc").as_str()),
        "{definition}"
    );

    let stderr = client.stderr();
    assert!(!stderr.contains("panicked"), "server panicked:\n{stderr}");
    client.shutdown();
}

// ---------------------------------------------------------------------------
// Task 12 — colours, inlay hints, semantic tokens
// ---------------------------------------------------------------------------

const SHOP_INV: &str = "\
[shop_inv]
stock1=bronze_axe,10,50
recol1s=8256
";

/// Colours and inlay hints over the wire, on the one file that carries both:
/// an `.inv` is a config kind, so it takes the recolour provider, and its
/// `stock1=` line is an `invManager` decoration.
#[test]
fn colours_and_inlay_hints_over_the_wire() {
    let fixture = Fixture::builder()
        .file("data/shop.inv", SHOP_INV)
        .file("data/inv.pack", "0=shop_inv\n")
        .build();
    let mut client = Client::spawn();
    client.initialize(fixture.root());
    await_scan(&mut client);
    let uri = client.open(&fixture.path("data/shop.inv"), SHOP_INV, "invconfig");

    let colors = client.request(
        "textDocument/documentColor",
        serde_json::json!({ "textDocument": { "uri": uri } }),
    );
    assert_eq!(
        colors,
        serde_json::json!([{
            "range": {
                "start": { "line": 2, "character": 8 },
                "end": { "line": 2, "character": 12 },
            },
            "color": { "red": 8.0f32 / 31.0, "green": 2.0f32 / 31.0, "blue": 0.0, "alpha": 1.0 },
        }]),
        "8256 is RGB555 (8, 2, 0)"
    );

    let presentations = client.request(
        "textDocument/colorPresentation",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "color": colors[0]["color"],
            "range": colors[0]["range"],
        }),
    );
    assert_eq!(
        presentations,
        serde_json::json!([{
            "label": "Model Recolor",
            "textEdit": { "range": colors[0]["range"], "newText": "8256" },
        }]),
        "the value round-trips through the picker"
    );

    let hints = client.request(
        "textDocument/inlayHint",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "range": {
                "start": { "line": 0, "character": 0 },
                "end": { "line": 3, "character": 0 },
            },
        }),
    );
    assert_eq!(
        hints,
        serde_json::json!([{
            "position": { "line": 1, "character": 23 },
            "label": "  quantity: 10, restockrate: 50 ticks (30 seconds)",
            "paddingLeft": true,
        }]),
        "one end-of-line hint, padded from the text"
    );

    let stderr = client.stderr();
    assert!(!stderr.contains("panicked"), "server panicked:\n{stderr}");
    client.shutdown();
}

/// `semanticTokens/full` then `full/delta`, including the legend the client
/// has to decode them with.
#[test]
fn semantic_tokens_full_then_delta_over_the_wire() {
    const TREES_LOC: &str = "[oak_tree]\nname=Oak tree\n";
    let fixture = Fixture::builder()
        .file("data/trees.loc", TREES_LOC)
        .file("data/loc.pack", "0=oak_tree\n")
        .build();
    let mut client = Client::spawn();
    let caps = client.initialize(fixture.root());
    let legend = caps
        .pointer("/capabilities/semanticTokensProvider/legend/tokenTypes")
        .and_then(|t| t.as_array())
        .unwrap_or_else(|| panic!("no semantic tokens legend: {caps}"));
    assert_eq!(legend.len(), 22, "{legend:?}");
    assert_eq!(legend[0].as_str(), Some("namespace"));
    assert_eq!(legend[12].as_str(), Some("function"));
    assert_eq!(
        caps.pointer("/capabilities/semanticTokensProvider/full/delta"),
        Some(&serde_json::Value::Bool(true)),
        "{caps}"
    );

    await_scan(&mut client);
    let uri = client.open(&fixture.path("data/trees.loc"), TREES_LOC, "locconfig");

    let full = client.request(
        "textDocument/semanticTokens/full",
        serde_json::json!({ "textDocument": { "uri": uri } }),
    );
    assert_eq!(
        full.get("data"),
        Some(&serde_json::json!([0, 1, 8, 12, 0])),
        "`oak_tree` as a function token — LOC's declaration override: {full}"
    );
    let result_id = full
        .get("resultId")
        .and_then(|id| id.as_str())
        .unwrap_or_else(|| panic!("a full response must carry a resultId: {full}"))
        .to_string();

    // Nothing changed, so the delta is empty rather than a repeat of the data.
    let delta = client.request(
        "textDocument/semanticTokens/full/delta",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "previousResultId": result_id,
        }),
    );
    assert_eq!(
        delta.get("edits"),
        Some(&serde_json::json!([])),
        "an unchanged document produces no edits: {delta}"
    );

    // A result id this server never handed out falls back to the full answer.
    let stale = client.request(
        "textDocument/semanticTokens/full/delta",
        serde_json::json!({
            "textDocument": { "uri": uri },
            "previousResultId": "not-a-result-id",
        }),
    );
    assert_eq!(
        stale.get("data"),
        Some(&serde_json::json!([0, 1, 8, 12, 0])),
        "{stale}"
    );

    let stderr = client.stderr();
    assert!(!stderr.contains("panicked"), "server panicked:\n{stderr}");
    client.shutdown();
}

/// A request sent straight after `didOpen`, with nothing in between, must be
/// answered against the opened document.
///
/// Arrival order is the whole basis of document synchronisation: an editor
/// opens a file and immediately asks about it, and there is no second chance
/// if the answer comes back empty — nothing invalidates it afterwards. The
/// server therefore processes one message at a time (`main.rs`); before that
/// it drove them through `buffer_unordered(4)`, and since every notification
/// handler yields at its `spawn_blocking`, the request's future started while
/// `didOpen` was still installing the document. Roughly one whole-suite run in
/// eleven lost this race, on this path and on `prepareRename`.
///
/// The race is decided by thread scheduling, so a single open cannot pin it
/// down; the loop is what gives this teeth, and the suite's other eleven
/// server processes supply the contention that made it show up at all.
#[test]
fn a_request_straight_after_did_open_sees_the_document() {
    const TREES_LOC: &str = "[oak_tree]\nname=Oak tree\n";
    let fixture = Fixture::builder()
        .file("data/trees.loc", TREES_LOC)
        .file("data/loc.pack", "0=oak_tree\n")
        .build();
    let mut client = Client::spawn();
    client.initialize(fixture.root());
    await_scan(&mut client);

    for round in 0..25 {
        // A fresh document each round: an already-open one is already in the
        // world, and would answer whoever won the race.
        let rel = format!("data/trees{round}.loc");
        fixture.write(&rel, TREES_LOC);
        let uri = client.open(&fixture.path(&rel), TREES_LOC, "locconfig");

        let full = client.request(
            "textDocument/semanticTokens/full",
            serde_json::json!({ "textDocument": { "uri": uri } }),
        );
        assert_eq!(
            full.get("data"),
            Some(&serde_json::json!([0, 1, 8, 12, 0])),
            "round {round}: the tokens of a just-opened document: {full}"
        );

        let prepared = client.request(
            "textDocument/prepareRename",
            serde_json::json!({
                "textDocument": { "uri": uri },
                "position": { "line": 0, "character": 3 },
            }),
        );
        assert_eq!(
            prepared.pointer("/placeholder").and_then(|p| p.as_str()),
            Some("oak_tree"),
            "round {round}: the rename target of a just-opened document: {prepared}"
        );

        client.close(&uri);
    }

    let stderr = client.stderr();
    assert!(!stderr.contains("panicked"), "server panicked:\n{stderr}");
    client.shutdown();
}

// ---------------------------------------------------------------------------
// Final review — the single message slot, and the refresh a background
// rebuild owes the client
// ---------------------------------------------------------------------------

/// **No handler may await a server→client request.**
///
/// The server processes one message at a time (`concurrency_level(1)`, and see
/// `main.rs` for why), so a handler blocked on a client's reply can never be
/// unblocked: the reply is an incoming message, and an incoming message needs
/// the slot the handler is holding. `executeCommand` used to await
/// `window/showDocument` from exactly there.
///
/// The client here never answers that request, which is the wedged-client case
/// in its strongest form. The command must still answer, and the server must
/// still serve everything after it.
#[test]
fn execute_command_answers_without_the_clients_reply() {
    let fixture = map_fixture();
    let mut client = Client::spawn();
    client.initialize(fixture.root());
    await_scan(&mut client);
    let uri = client.open(&fixture.path("maps/m50_50.jm2"), M50_50_JM2, "jm2");

    client.stall("window/showDocument");
    client.request(
        "workspace/executeCommand",
        serde_json::json!({
            "command": "runescript.jumpToMapSection",
            "arguments": [uri, 2],
        }),
    );

    // The request did go out; it is simply never going to be answered.
    client
        .wait_for(Duration::from_secs(2), |msg| {
            msg.get("method").and_then(|m| m.as_str()) == Some("window/showDocument")
        })
        .expect("executeCommand must still ask the client to reveal the section");

    // And the message slot is free: a later request is served normally.
    let lenses = client.request(
        "textDocument/codeLens",
        serde_json::json!({ "textDocument": { "uri": uri } }),
    );
    assert_eq!(
        lenses.as_array().map(Vec::len),
        Some(3),
        "the server must keep serving with a reply outstanding: {lenses}"
    );

    let stderr = client.stderr();
    assert!(!stderr.contains("panicked"), "server panicked:\n{stderr}");
    client.shutdown();
}

/// `workspace/semanticTokens/refresh` after a rebuild the client did not ask
/// for.
///
/// A semantic token is a function of the *workspace*, not of the file's own
/// text: `~a_proc` classifies as a proc only because something declares
/// `a_proc`. So a file appearing on disk changes the tokens of every open
/// buffer, and unless the server says so the client goes on painting what it
/// was last sent.
#[test]
fn a_watched_file_change_refreshes_semantic_tokens() {
    let fixture = Fixture::builder()
        .file("engine.rs2", "[command,mes](string $text)\n")
        .file("script.pack", "0=mes\n")
        .file(
            "scripts/b.rs2",
            "[proc,b_proc](int $n)(int)\nreturn(~a_proc($n));\n",
        )
        .build();
    let mut client = Client::spawn();
    client.initialize(fixture.root());
    await_scan(&mut client);

    let uri = client.open(
        &fixture.path("scripts/b.rs2"),
        "[proc,b_proc](int $n)(int)\nreturn(~a_proc($n));\n",
        "runescript",
    );
    client.request(
        "textDocument/semanticTokens/full",
        serde_json::json!({ "textDocument": { "uri": uri } }),
    );

    // `a_proc` is declared on disk, outside every open buffer.
    let created = fixture.write(
        "scripts/a.rs2",
        "[proc,a_proc](int $count)(int)\nreturn($count);\n",
    );
    client.notify(
        "workspace/didChangeWatchedFiles",
        serde_json::json!({
            "changes": [{ "uri": harness::path_to_uri(&created), "type": 1 }]
        }),
    );

    client
        .wait_for(Duration::from_secs(2), |msg| {
            msg.get("method").and_then(|m| m.as_str()) == Some("workspace/semanticTokens/refresh")
        })
        .expect("a watched-file rebuild must tell the client its tokens are stale");

    let stderr = client.stderr();
    assert!(!stderr.contains("panicked"), "server panicked:\n{stderr}");
    client.shutdown();
}

/// `workspace/didChangeWorkspaceFolders` end to end.
///
/// Zed sends this whenever a folder is added to or removed from the project,
/// gated on the `workspaceFolders.changeNotifications` capability this server
/// advertises. Without a handler the added folder was silently invisible: no
/// scan, no watchers, no diagnostics, and every feature in it gated off
/// because it was outside every workspace root.
#[test]
fn adding_a_workspace_folder_indexes_it() {
    let first = Fixture::builder()
        .file("engine.rs2", "[command,mes](string $text)\n")
        .file("script.pack", "0=mes\n")
        .file("scripts/a.rs2", "[proc,a_proc](int $n)(int)\nreturn($n);\n")
        .build();
    let second = Fixture::builder()
        .file(
            "scripts/b.rs2",
            "[proc,b_proc](int $n)(int)\nreturn(~a_proc($n));\n",
        )
        .build();

    let mut client = Client::spawn();
    client.initialize(first.root());
    await_scan(&mut client);
    // Consume the startup registration, so the one asserted below is the
    // replacement the folder change sends.
    client
        .wait_for(Duration::from_secs(2), |msg| {
            msg.get("method").and_then(|m| m.as_str()) == Some("client/registerCapability")
        })
        .expect("the startup watcher registration");

    let b_text = "[proc,b_proc](int $n)(int)\nreturn(~a_proc($n));\n";
    let b_uri = client.open(&second.path("scripts/b.rs2"), b_text, "runescript");

    // Outside every workspace folder, so the gate refuses it.
    let position = position_of(b_text, 1, "a_proc");
    let before = client.request(
        "textDocument/definition",
        text_position(&b_uri, position.clone()),
    );
    assert!(
        before.is_null(),
        "a file outside every workspace folder gets nothing: {before}"
    );

    client.notify(
        "workspace/didChangeWorkspaceFolders",
        serde_json::json!({
            "event": {
                "added": [{
                    "uri": harness::path_to_uri(second.root()),
                    "name": "second",
                }],
                "removed": [],
            }
        }),
    );

    let log = client
        .wait_for(Duration::from_secs(10), |msg| {
            msg.pointer("/params/message")
                .and_then(|m| m.as_str())
                .is_some_and(|m| m.starts_with("workspace folders changed"))
        })
        .expect("the added folder must be rescanned");
    let message = log
        .pointer("/params/message")
        .and_then(|m| m.as_str())
        .unwrap_or_default();
    assert!(
        message.contains("2 folders") && message.contains("4 files"),
        "both folders must be scanned in one pass: {message}"
    );

    // The watchers are re-registered so the new folder's `.git/HEAD` is
    // watched too.
    let registration = client
        .wait_for(Duration::from_secs(2), |msg| {
            msg.get("method").and_then(|m| m.as_str()) == Some("client/registerCapability")
        })
        .expect("the watchers must be re-registered for the new root set");
    let patterns: Vec<String> = registration
        .pointer("/params/registrations/0/registerOptions/watchers")
        .and_then(|w| w.as_array())
        .map(|watchers| {
            watchers
                .iter()
                .filter_map(|w| w.get("globPattern").and_then(|g| g.as_str()))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    for root in [first.root(), second.root()] {
        let head = format!("{}/.git/HEAD", root.display());
        assert!(patterns.contains(&head), "expected {head} in {patterns:?}");
    }

    // The gate is open now, and the cross-folder reference resolves.
    let after = client.request("textDocument/definition", text_position(&b_uri, position));
    assert_eq!(
        after.get("uri").and_then(|u| u.as_str()),
        Some(first.uri("scripts/a.rs2").as_str()),
        "the added folder's reference must reach the first folder's proc: {after}"
    );

    let stderr = client.stderr();
    assert!(!stderr.contains("panicked"), "server panicked:\n{stderr}");
    client.shutdown();
}
