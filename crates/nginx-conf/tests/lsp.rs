//! `nginx-conf lsp` end to end, over stdio: the handshake, the main loop and the settings
//! exchange. The features themselves are tested next to their handlers.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests"
)]

use std::io::{BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

use lsp_server::{Message, Notification, Request, RequestId, Response};
use serde_json::{Value, json};

/// How long any one message may take before the test fails instead of hanging.
const TIMEOUT: Duration = Duration::from_secs(20);

const URI: &str = "file:///etc/nginx/nginx.conf";

/// A running server and what it sent that no request waited for.
struct Session {
    child:    Child,
    stdin:    ChildStdin,
    incoming: Receiver<Message>,
    next_id:  i32,
    /// Notifications from the server, in order.
    notified: Vec<Notification>,
    /// The settings to answer `workspace/configuration` with.
    settings: Value,
}

impl Session {
    fn start(capabilities: &Value, options: &Value, settings: Value) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_nginx-conf"))
            .arg("lsp")
            .env("NGINX_CONF_LOG", "debug")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (sender, incoming) = mpsc::channel();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            while let Ok(Some(message)) = Message::read(&mut reader) {
                if sender.send(message).is_err() {
                    break;
                }
            }
        });
        let mut session = Self {
            child,
            stdin,
            incoming,
            next_id: 0,
            notified: Vec::new(),
            settings,
        };
        let result = session.request(
            "initialize",
            json!({
                "capabilities": capabilities, "processId": null, "rootUri": null,
                "initializationOptions": options,
            }),
        );
        assert!(result["capabilities"]["documentFormattingProvider"] == json!(true));
        session.notify("initialized", json!({}));
        session
    }

    fn send(&mut self, message: &Message) {
        message.write(&mut self.stdin).unwrap();
        self.stdin.flush().unwrap();
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(&Notification::new(method.to_owned(), params).into());
    }

    fn receive(&mut self) -> Message {
        self.incoming
            .recv_timeout(TIMEOUT)
            .expect("a message from the server in time")
    }

    /// Answers a request from the server.
    fn answer(&mut self, request: &Request) {
        let result = match request.method.as_str() {
            "workspace/configuration" => json!([self.settings.clone()]),
            _ => Value::Null,
        };
        self.send(&Response::new_ok(request.id.clone(), result).into());
    }

    /// Sends a request and waits for its response, answering the server's own requests and
    /// keeping its notifications meanwhile.
    fn request_raw(&mut self, method: &str, params: Value) -> Response {
        self.next_id += 1_i32;
        let id = RequestId::from(self.next_id);
        self.send(&Request::new(id.clone(), method.to_owned(), params).into());
        loop {
            match self.receive() {
                Message::Response(response) if response.id == id => return response,
                Message::Response(other) => panic!("unexpected response {other:?}"),
                Message::Request(request) => self.answer(&request),
                Message::Notification(notification) => self.notified.push(notification),
            }
        }
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.request_raw(method, params)
            .response_result
            .unwrap_or_else(|error| panic!("{method} failed: {error:?}"))
    }

    /// The next `publishDiagnostics` for `uri`, in a kept notification or a new one.
    fn diagnostics(&mut self, uri: &str) -> Value {
        loop {
            let kept = self.notified.iter().position(|n| {
                n.method == "textDocument/publishDiagnostics" && n.params["uri"] == json!(uri)
            });
            if let Some(index) = kept {
                return self.notified.remove(index).params;
            }
            match self.receive() {
                Message::Notification(notification) => self.notified.push(notification),
                Message::Request(request) => self.answer(&request),
                Message::Response(other) => panic!("unexpected response {other:?}"),
            }
        }
    }

    fn open(&mut self, text: &str) { self.open_uri(URI, text); }

    fn open_uri(&mut self, uri: &str, text: &str) {
        self.notify(
            "textDocument/didOpen",
            json!({ "textDocument": {
                "uri": uri, "languageId": "nginx", "version": 1_i32, "text": text,
            }}),
        );
    }

    /// Replaces the whole text of `uri`.
    fn replace(&mut self, uri: &str, version: i32, text: &str) {
        self.notify(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": uri, "version": version },
                "contentChanges": [{ "text": text }],
            }),
        );
    }

    /// Keeps what the server has sent so far, without waiting.
    fn poll(&mut self) {
        while let Ok(message) = self.incoming.try_recv() {
            match message {
                Message::Notification(notification) => self.notified.push(notification),
                Message::Request(request) => self.answer(&request),
                Message::Response(other) => panic!("unexpected response {other:?}"),
            }
        }
    }

    /// Whether a `publishDiagnostics` for `uri` at `version` has arrived.
    fn has_diagnostics(&self, uri: &str, version: i32) -> bool {
        self.notified.iter().any(|n| {
            n.method == "textDocument/publishDiagnostics"
                && n.params["uri"] == json!(uri)
                && n.params["version"] == json!(version)
        })
    }

    /// Ends the session the way the protocol asks, and returns the exit code.
    fn shut_down(mut self) -> i32 {
        assert_eq!(self.request("shutdown", Value::Null), Value::Null);
        self.notify("exit", Value::Null);
        self.child.wait().unwrap().code().unwrap()
    }
}

#[test]
fn diagnostics_follow_edits_and_formatting_works() {
    let capabilities = json!({
        "workspace": { "configuration": true },
        "textDocument": { "publishDiagnostics": { "relatedInformation": true } },
    });
    let mut session = Session::start(&capabilities, &Value::Null, Value::Null);

    session.open("http {\n  sendfile on;\n");
    let published = session.diagnostics(URI);
    assert_eq!(published["version"], json!(1_i32));
    let diagnostics = published["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 1, "{published}");
    assert_eq!(diagnostics[0]["code"], json!("syntax"));

    // Close the block with an incremental edit at the end of the text.
    session.notify(
        "textDocument/didChange",
        json!({
            "textDocument": { "uri": URI, "version": 2_i32 },
            "contentChanges": [{
                "range": { "start": { "line": 2_i32, "character": 0_i32 },
                           "end": { "line": 2_i32, "character": 0_i32 } },
                "text": "}\n",
            }],
        }),
    );
    let published = session.diagnostics(URI);
    assert_eq!(published["version"], json!(2_i32));
    assert_eq!(published["diagnostics"], json!([]));

    let edits = session.request(
        "textDocument/formatting",
        json!({ "textDocument": { "uri": URI }, "options": { "tabSize": 8_i32, "insertSpaces": false } }),
    );
    assert_eq!(edits, json!([]), "already formatted");

    let unknown = session.request_raw("nginx/noSuchThing", json!({}));
    assert_eq!(unknown.response_result.unwrap_err().code, -32601_i32);

    session.notify("textDocument/didClose", json!({ "textDocument": { "uri": URI } }));
    assert_eq!(session.diagnostics(URI)["diagnostics"], json!([]));
    assert_eq!(session.shut_down(), 0_i32);
}

#[test]
fn typing_in_one_file_does_not_hold_back_another() {
    const OTHER: &str = "file:///etc/nginx/conf.d/other.conf";
    let mut session = Session::start(&json!({}), &Value::Null, Value::Null);
    session.open("events {}\n");
    session.open_uri(OTHER, "events {}\n");
    session.diagnostics(URI);
    session.diagnostics(OTHER);

    // An edit to `URI`, then steady typing in `OTHER`, an edit every 30 ms for over a second.
    // `URI`'s diagnostics are due 150 ms after its edit, while the typing goes on.
    session.replace(URI, 2_i32, "events {\n");
    let mut arrived = false;
    for version in 2_i32..40_i32 {
        session.replace(OTHER, version, "events {}\n# typing\n");
        thread::sleep(Duration::from_millis(30));
        session.poll();
        if session.has_diagnostics(URI, 2_i32) {
            arrived = true;
            break;
        }
    }
    assert!(arrived, "diagnostics held back until the typing stopped");
    assert_eq!(session.shut_down(), 0_i32);
}

#[test]
fn settings_from_the_editor_apply() {
    // `initializationOptions` turn `bom` off, `workspace/configuration` (asked for after
    // `initialized`) makes `syntax` a hint and leaves `diagnostics.disabled` unset, so `bom`
    // stays off.
    let capabilities = json!({ "workspace": { "configuration": true } });
    let options = json!({ "diagnostics": { "disabled": ["bom"] } });
    let settings = json!({ "diagnostics": { "disabled": null, "severity": { "syntax": "hint" } } });
    let mut session = Session::start(&capabilities, &options, settings);
    session.open("\u{feff}http {");
    // A publication before the editor's settings arrived may come first; wait for the one after.
    loop {
        let published = session.diagnostics(URI);
        let diagnostics = published["diagnostics"].as_array().unwrap();
        assert_eq!(diagnostics.len(), 1, "{published}");
        assert_eq!(diagnostics[0]["code"], json!("syntax"));
        if diagnostics[0]["severity"] == json!(4_i32) {
            break;
        }
    }
    assert_eq!(session.shut_down(), 0_i32);
}

#[test]
fn settings_pushed_without_workspace_configuration_apply() {
    // A client that can't answer `workspace/configuration` sends the settings in
    // `didChangeConfiguration`, under the section or bare.
    let mut session = Session::start(&json!({}), &Value::Null, Value::Null);
    session.open("http {");
    let severity = |session: &mut Session| {
        let published = session.diagnostics(URI);
        let diagnostics = published["diagnostics"].as_array().unwrap();
        assert_eq!(diagnostics.len(), 1, "{published}");
        assert_eq!(diagnostics[0]["code"], json!("syntax"));
        diagnostics[0]["severity"].clone()
    };
    assert_eq!(severity(&mut session), json!(1_i32));

    session.notify(
        "workspace/didChangeConfiguration",
        json!({ "settings": { "nginx-conf-lang": {
            "diagnostics": { "severity": { "syntax": "hint" } },
        }}}),
    );
    assert_eq!(severity(&mut session), json!(4_i32));

    session.notify(
        "workspace/didChangeConfiguration",
        json!({ "settings": { "diagnostics": { "severity": { "syntax": "warning" } } } }),
    );
    assert_eq!(severity(&mut session), json!(2_i32));
    assert_eq!(session.shut_down(), 0_i32);
}

#[test]
fn utf8_positions_when_offered() {
    let capabilities = json!({ "general": { "positionEncodings": ["utf-8", "utf-16"] } });
    let mut child = Command::new(env!("CARGO_BIN_EXE_nginx-conf"))
        .arg("lsp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let initialize = Request::new(
        RequestId::from(1_i32),
        "initialize".to_owned(),
        json!({ "capabilities": capabilities, "processId": null, "rootUri": null }),
    );
    Message::from(initialize).write(&mut stdin).unwrap();
    let Some(Message::Response(response)) = Message::read(&mut stdout).unwrap() else {
        panic!("a response");
    };
    let result = response.response_result.unwrap();
    assert_eq!(result["capabilities"]["positionEncoding"], json!("utf-8"));
    // `exit` without `shutdown` is an error exit.
    Message::from(Notification::new("initialized".to_owned(), json!({})))
        .write(&mut stdin)
        .unwrap();
    Message::from(Notification::new("exit".to_owned(), Value::Null))
        .write(&mut stdin)
        .unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(1_i32));
}
