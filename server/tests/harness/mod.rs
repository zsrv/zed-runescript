//! End-to-end test harness: spawns the built language-server binary and speaks
//! Content-Length-framed JSON-RPC 2.0 to it over stdin/stdout.
//!
//! Every timeout in here is deliberate: a hung server must fail the individual
//! test rather than wedge the whole suite.
#![allow(dead_code)]

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};

/// How long any single request may take before the test fails.
pub const TIMEOUT: Duration = Duration::from_secs(20);

// ---------------------------------------------------------------------------
// Fixture workspace
// ---------------------------------------------------------------------------

/// Builder for a throwaway on-disk workspace.
///
/// ```ignore
/// let fixture = Fixture::builder()
///     .file("engine.rs2", "[command,foo](int $a)(int)\n")
///     .file("script.pack", "")
///     .build();
/// ```
pub struct FixtureBuilder {
    files: Vec<(String, String)>,
}

pub struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    pub fn builder() -> FixtureBuilder {
        FixtureBuilder { files: Vec::new() }
    }

    /// Absolute path of the workspace root.
    pub fn root(&self) -> &Path {
        self.dir.path()
    }

    /// Absolute path of a file inside the workspace.
    pub fn path(&self, rel: &str) -> PathBuf {
        self.dir.path().join(rel)
    }

    /// `file://` URI of a file inside the workspace.
    pub fn uri(&self, rel: &str) -> String {
        path_to_uri(&self.path(rel))
    }

    /// Write (or overwrite) a file after the fixture has been built.
    pub fn write(&self, rel: &str, contents: &str) -> PathBuf {
        let path = self.path(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create fixture parent dir");
        }
        std::fs::write(&path, contents).expect("write fixture file");
        path
    }
}

impl FixtureBuilder {
    pub fn file(mut self, rel: &str, contents: &str) -> Self {
        self.files.push((rel.to_string(), contents.to_string()));
        self
    }

    pub fn build(self) -> Fixture {
        let dir = tempfile::Builder::new()
            .prefix("runescript-lsp-")
            .tempdir()
            .expect("create tempdir");
        let fixture = Fixture { dir };
        for (rel, contents) in self.files {
            fixture.write(&rel, &contents);
        }
        fixture
    }
}

/// Convert an absolute filesystem path to a `file://` URI.
pub fn path_to_uri(path: &Path) -> String {
    let s = path.to_str().expect("fixture path is valid UTF-8");
    #[cfg(windows)]
    let s = &s.replace('\\', "/");
    let mut out = String::from("file://");
    if !s.starts_with('/') {
        out.push('/');
    }
    for ch in s.chars() {
        match ch {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '-' | '.' | '_' | '~' | '/' | ':' => out.push(ch),
            other => {
                let mut buf = [0u8; 4];
                for b in other.encode_utf8(&mut buf).as_bytes() {
                    out.push_str(&format!("%{:02X}", b));
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// JSON-RPC client
// ---------------------------------------------------------------------------

/// A live language-server process plus a JSON-RPC client speaking to it.
pub struct Client {
    child: Child,
    stdin: Option<ChildStdin>,
    incoming: Receiver<Value>,
    /// Server→client messages that were not the response we were waiting for.
    buffered: VecDeque<Value>,
    stderr: Arc<Mutex<String>>,
    next_id: i64,
    exited: bool,
    /// Server→client request methods this client deliberately leaves
    /// unanswered — see [`Client::stall`].
    stalled: Vec<String>,
}

impl Client {
    /// Spawn the language server binary built by this crate.
    pub fn spawn() -> Client {
        let exe = env!("CARGO_BIN_EXE_runescript-language-server");
        let mut child = Command::new(exe)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap_or_else(|e| panic!("failed to spawn {exe}: {e}"));

        let stdin = child.stdin.take().expect("child stdin");
        let stdout = child.stdout.take().expect("child stdout");
        let child_stderr = child.stderr.take().expect("child stderr");

        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            while let Some(msg) = read_message(&mut reader) {
                if tx.send(msg).is_err() {
                    break;
                }
            }
        });

        let stderr = Arc::new(Mutex::new(String::new()));
        {
            let sink = Arc::clone(&stderr);
            std::thread::spawn(move || {
                let mut reader = BufReader::new(child_stderr);
                let mut buf = String::new();
                loop {
                    let mut chunk = [0u8; 4096];
                    match reader.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            buf.push_str(&String::from_utf8_lossy(&chunk[..n]));
                            if let Ok(mut guard) = sink.lock() {
                                guard.push_str(&buf);
                            }
                            buf.clear();
                        }
                    }
                }
            });
        }

        Client {
            child,
            stdin: Some(stdin),
            incoming: rx,
            buffered: VecDeque::new(),
            stderr,
            next_id: 0,
            exited: false,
            stalled: Vec::new(),
        }
    }

    /// Stop answering the server→client request `method`, the way a busy or
    /// wedged client would.
    ///
    /// This is how a test proves the server does not *await* a reply it may
    /// never get: with tower-lsp's one message slot, a handler blocked on a
    /// client response can never be unblocked, since the response would need
    /// the slot the handler is holding.
    pub fn stall(&mut self, method: &str) {
        self.stalled.push(method.to_string());
    }

    /// Everything the server has written to stderr so far.
    pub fn stderr(&self) -> String {
        self.stderr.lock().map(|g| g.clone()).unwrap_or_default()
    }

    /// Send a request and return its `result`, panicking if the server replies
    /// with an error or fails to reply in time.
    pub fn request(&mut self, method: &str, params: Value) -> Value {
        let response = self.request_raw(method, params);
        if let Some(err) = response.get("error") {
            panic!("{method} returned an error: {err}");
        }
        response
            .get("result")
            .cloned()
            .unwrap_or_else(|| panic!("{method} response has no result: {response}"))
    }

    /// Send a request and return the whole response object (`result` or `error`).
    pub fn request_raw(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        let mut msg = json!({ "jsonrpc": "2.0", "id": id, "method": method });
        if !params.is_null() {
            msg["params"] = params;
        }
        self.send(msg);
        self.await_response(id, method)
    }

    /// Send a notification (no response expected).
    pub fn notify(&mut self, method: &str, params: Value) {
        let mut msg = json!({ "jsonrpc": "2.0", "method": method });
        if !params.is_null() {
            msg["params"] = params;
        }
        self.send(msg);
    }

    /// `initialize` + `initialized`, rooted at `root`. Returns the
    /// `InitializeResult`.
    pub fn initialize(&mut self, root: &Path) -> Value {
        self.initialize_with(root, Value::Null)
    }

    /// `initialize` + `initialized` with explicit `initializationOptions`.
    pub fn initialize_with(&mut self, root: &Path, options: Value) -> Value {
        let uri = path_to_uri(root);
        let result = self.request(
            "initialize",
            json!({
                "processId": std::process::id(),
                "rootUri": uri,
                "capabilities": client_capabilities(),
                "initializationOptions": options,
                "workspaceFolders": [{ "uri": uri, "name": "fixture" }],
            }),
        );
        self.notify("initialized", json!({}));
        result
    }

    /// `textDocument/didOpen` for a file already written into the fixture.
    pub fn open(&mut self, path: &Path, text: &str, language_id: &str) -> String {
        let uri = path_to_uri(path);
        self.notify(
            "textDocument/didOpen",
            json!({
                "textDocument": {
                    "uri": uri,
                    "languageId": language_id,
                    "version": 1,
                    "text": text,
                }
            }),
        );
        uri
    }

    /// `textDocument/didChange` with full-document sync.
    pub fn change(&mut self, uri: &str, version: i32, text: &str) {
        self.notify(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": uri, "version": version },
                "contentChanges": [{ "text": text }],
            }),
        );
    }

    /// `textDocument/didClose`.
    pub fn close(&mut self, uri: &str) {
        self.notify(
            "textDocument/didClose",
            json!({ "textDocument": { "uri": uri } }),
        );
    }

    /// Pop the first buffered server→client message whose `method` matches,
    /// waiting up to `timeout` for one to arrive.
    pub fn wait_for_notification(&mut self, method: &str, timeout: Duration) -> Option<Value> {
        self.wait_for(timeout, |msg| {
            msg.get("method").and_then(Value::as_str) == Some(method)
        })
    }

    /// Wait for a server→client message satisfying `want`, buffering (and
    /// answering) everything else.
    pub fn wait_for(&mut self, timeout: Duration, want: impl Fn(&Value) -> bool) -> Option<Value> {
        if let Some(pos) = self.buffered.iter().position(&want) {
            return self.buffered.remove(pos);
        }
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return None;
            }
            match self.incoming.recv_timeout(remaining) {
                Ok(msg) => {
                    self.answer_if_request(&msg);
                    if want(&msg) {
                        return Some(msg);
                    }
                    self.buffered.push_back(msg);
                }
                Err(RecvTimeoutError::Timeout) => return None,
                Err(RecvTimeoutError::Disconnected) => return None,
            }
        }
    }

    /// Reply `null` to a server→client **request** (one with both an `id` and
    /// a `method`), the way a real client does.
    ///
    /// Without this the server's `client/registerCapability` never resolves
    /// and `initialized` blocks forever. The message is still buffered, so a
    /// test can assert on what was registered.
    fn answer_if_request(&mut self, msg: &Value) {
        let (Some(id), Some(method)) = (msg.get("id"), msg.get("method")) else {
            return;
        };
        if msg.get("result").is_some() || msg.get("error").is_some() {
            return; // a response, not a request
        }
        if self
            .stalled
            .iter()
            .any(|stalled| method.as_str() == Some(stalled.as_str()))
        {
            return;
        }
        let id = id.clone();
        // `window/showDocument` is the one server→client request whose result
        // has a required field; `null` would come back to the server as a
        // deserialization error rather than an answer.
        let result = match method.as_str() {
            Some("window/showDocument") => json!({ "success": true }),
            _ => Value::Null,
        };
        self.send(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }

    /// All server→client messages received but not consumed by a request.
    pub fn buffered(&self) -> Vec<Value> {
        self.buffered.iter().cloned().collect()
    }

    /// Graceful `shutdown` + `exit`; asserts a clean process exit.
    pub fn shutdown(&mut self) {
        self.request("shutdown", Value::Null);
        self.notify("exit", Value::Null);
        // Real clients (Zed included) drop the pipe after `exit`; tower-lsp's
        // serve loop finishes on stdin EOF, so closing it is what actually
        // ends the process.
        self.stdin.take();
        self.exited = true;
        let deadline = std::time::Instant::now() + TIMEOUT;
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => {
                    assert!(
                        status.success(),
                        "server exited with {status}; stderr:\n{}",
                        self.stderr()
                    );
                    return;
                }
                Ok(None) => {
                    if std::time::Instant::now() >= deadline {
                        let _ = self.child.kill();
                        panic!("server did not exit within {TIMEOUT:?}");
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => panic!("try_wait failed: {e}"),
            }
        }
    }

    fn send(&mut self, msg: Value) {
        let body = serde_json::to_vec(&msg).expect("serialize request");
        let header = format!("Content-Length: {}\r\n\r\n", body.len());
        let stderr = self.stderr();
        let stdin = self
            .stdin
            .as_mut()
            .expect("client stdin was already closed by shutdown()");
        if stdin.write_all(header.as_bytes()).is_err()
            || stdin.write_all(&body).is_err()
            || stdin.flush().is_err()
        {
            panic!("server closed its stdin (it probably died); stderr:\n{stderr}");
        }
    }

    fn await_response(&mut self, id: i64, method: &str) -> Value {
        if let Some(pos) = self.buffered.iter().position(|m| matches_id(m, id)) {
            return self.buffered.remove(pos).expect("buffered response");
        }
        let deadline = std::time::Instant::now() + TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                panic!(
                    "timed out after {TIMEOUT:?} waiting for a response to {method}; stderr:\n{}",
                    self.stderr()
                );
            }
            match self.incoming.recv_timeout(remaining) {
                Ok(msg) => {
                    if matches_id(&msg, id) {
                        return msg;
                    }
                    self.answer_if_request(&msg);
                    self.buffered.push_back(msg);
                }
                Err(RecvTimeoutError::Timeout) => panic!(
                    "timed out after {TIMEOUT:?} waiting for a response to {method}; stderr:\n{}",
                    self.stderr()
                ),
                Err(RecvTimeoutError::Disconnected) => panic!(
                    "server closed stdout before answering {method}; stderr:\n{}",
                    self.stderr()
                ),
            }
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if !self.exited {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

fn matches_id(msg: &Value, id: i64) -> bool {
    msg.get("id").and_then(Value::as_i64) == Some(id)
        && (msg.get("result").is_some() || msg.get("error").is_some())
}

/// Read one Content-Length-framed message. Returns `None` at EOF.
fn read_message<R: Read>(reader: &mut BufReader<R>) -> Option<Value> {
    let mut content_length: Option<usize> = None;
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => return None,
            Ok(_) => {}
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some(rest) = trimmed
            .split_once(':')
            .filter(|(name, _)| name.eq_ignore_ascii_case("content-length"))
            .map(|(_, v)| v.trim())
        {
            content_length = rest.parse().ok();
        }
    }
    let len = content_length?;
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

/// A trimmed-down approximation of Zed's client capabilities (Z§B):
/// UTF-16 positions only, markdown hover, prepare-rename support.
pub fn client_capabilities() -> Value {
    json!({
        "general": { "positionEncodings": ["utf-16"] },
        "workspace": {
            "workspaceFolders": true,
            "configuration": true,
            "applyEdit": true,
            "workspaceEdit": {
                "documentChanges": true,
                "resourceOperations": ["create", "rename", "delete"],
            },
            "didChangeWatchedFiles": { "dynamicRegistration": true, "relativePatternSupport": true },
            "semanticTokens": { "refreshSupport": true },
            "fileOperations": { "willRename": true, "didRename": true },
        },
        "textDocument": {
            "synchronization": { "didSave": true },
            "hover": { "contentFormat": ["markdown", "plaintext"] },
            "definition": { "linkSupport": true },
            "rename": { "prepareSupport": true },
            "completion": {
                "completionItem": { "snippetSupport": true, "labelDetailsSupport": true },
            },
            "signatureHelp": {
                "signatureInformation": {
                    "parameterInformation": { "labelOffsetSupport": true },
                    "activeParameterSupport": true,
                },
            },
            "publishDiagnostics": { "versionSupport": true, "tagSupport": { "valueSet": [1, 2] } },
            "inlayHint": { "resolveSupport": { "properties": [] } },
            "colorProvider": { "dynamicRegistration": false },
            "codeLens": {},
        },
    })
}
