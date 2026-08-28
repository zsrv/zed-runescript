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
