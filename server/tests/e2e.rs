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
