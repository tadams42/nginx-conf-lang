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
    /// Requests from the server, in order.
    requests: Vec<Request>,
}

impl Session {
    fn start(capabilities: &Value, options: &Value, settings: Value) -> Self {
        Self::start_in(&Value::Null, capabilities, options, settings).0
    }

    /// Starts a server with workspace folders `folders` (a list of URIs, or `null`), and returns
    /// it with the `initialize` result.
    fn start_in(
        folders: &Value, capabilities: &Value, options: &Value, settings: Value,
    ) -> (Self, Value) {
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
            requests: Vec::new(),
        };
        let folders = folders.as_array().map(|uris| {
            uris.iter()
                .map(|uri| json!({ "uri": uri, "name": "folder" }))
                .collect::<Vec<_>>()
        });
        let result = session.request(
            "initialize",
            json!({
                "capabilities": capabilities, "processId": null, "rootUri": null,
                "initializationOptions": options, "workspaceFolders": folders,
            }),
        );
        assert!(result["capabilities"]["documentFormattingProvider"] == json!(true));
        session.notify("initialized", json!({}));
        (session, result)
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
        self.requests.push(request.clone());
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

    /// The next `method` notification about `uri` for which `wanted` holds. Earlier ones about
    /// `uri` are dropped.
    fn wait_for(&mut self, method: &str, uri: &str, wanted: impl Fn(&Value) -> bool) -> Value {
        loop {
            while let Some(index) = self
                .notified
                .iter()
                .position(|n| n.method == method && n.params["uri"] == json!(uri))
            {
                let params = self.notified.remove(index).params;
                if wanted(&params) {
                    return params;
                }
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

    session.open("http {\n    sendfile on;\n");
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

/// A125: a file the editor takes for nginx by its name that isn't gets no diagnostics and no
/// formatting, and its status says why.
#[test]
fn a_file_that_is_not_nginx_is_left_alone() {
    let mut session = Session::start(&json!({}), &Value::Null, Value::Null);
    let uri = "file:///nginx-conf-test-none/sites-available/vhost";
    session.open_uri(uri, "<VirtualHost *:80>\n  ServerName x\n</VirtualHost>\n");
    assert_eq!(session.diagnostics(uri)["diagnostics"], json!([]));
    let status = session.wait_for("nginx/status", uri, |_| true);
    assert_eq!(status["context"]["source"], json!("foreign"), "{status}");
    let edits = session.request(
        "textDocument/formatting",
        json!({ "textDocument": { "uri": uri }, "options": { "tabSize": 4_i32, "insertSpaces": true } }),
    );
    assert_eq!(edits, Value::Null);
    let tokens = session.request(
        "textDocument/semanticTokens/full",
        json!({ "textDocument": { "uri": uri } }),
    );
    assert_eq!(tokens["data"], json!([]));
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

/// The codes and severities of a `publishDiagnostics`.
fn codes(published: &Value) -> Vec<(String, i64)> {
    published["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| {
            (
                d["code"].as_str().unwrap_or_default().to_owned(),
                d["severity"].as_i64().unwrap(),
            )
        })
        .collect()
}

#[test]
fn the_project_settings_file_is_read_and_reloaded() {
    let folder = tempfile::tempdir().unwrap();
    let folder_uri = format!("file://{}", folder.path().display());
    let settings_path = folder.path().join(".nginx-conf-lang.toml");
    let settings_uri = format!("{folder_uri}/.nginx-conf-lang.toml");
    let document = format!("{folder_uri}/conf/nginx.conf");
    std::fs::write(
        &settings_path,
        "[diagnostics]\n# the BOM is fine here\ndisabled = [\"bom\"]\n",
    )
    .unwrap();

    let capabilities = json!({ "workspace": { "didChangeWatchedFiles": {
        "dynamicRegistration": true, "relativePatternSupport": true,
    }}});
    let (mut session, result) =
        Session::start_in(&json!([folder_uri]), &capabilities, &Value::Null, Value::Null);
    assert_eq!(result["capabilities"]["experimental"]["nginx/status"], json!(true));

    session.open_uri(&document, "\u{feff}http {");
    let published = session.diagnostics(&document);
    assert_eq!(codes(&published), [("syntax".to_owned(), 1)], "bom off");
    let status = session.wait_for("nginx/status", &document, |_| true);
    assert_eq!(status["settings"], json!({ "file": settings_uri, "health": "ok" }));
    // Every settings file in the folder is watched, and every `nginx.conf` in it for the scan for
    // roots.
    let watchers: Vec<Value> = session
        .requests
        .iter()
        .filter(|r| r.method == "client/registerCapability")
        .flat_map(|r| r.params["registrations"].as_array().unwrap().clone())
        .filter(|r| r["method"] == json!("workspace/didChangeWatchedFiles"))
        .flat_map(|r| r["registerOptions"]["watchers"].as_array().unwrap().clone())
        .collect();
    assert_eq!(
        watchers,
        [
            json!({ "globPattern": { "baseUri": format!("{folder_uri}/"), "pattern": "**/.nginx-conf-lang.toml" } }),
            json!({ "globPattern": { "baseUri": format!("{folder_uri}/"), "pattern": "**/nginx.conf" } }),
        ]
    );

    let changed = |session: &mut Session, kind: i32| {
        session.notify(
            "workspace/didChangeWatchedFiles",
            json!({ "changes": [{ "uri": settings_uri, "type": kind }] }),
        );
    };

    // An invalid file: an error on the file, and the document as if there were no file.
    let invalid = r#"diagnostics = { disabled = "bom" }"#;
    std::fs::write(&settings_path, invalid).unwrap();
    changed(&mut session, 2_i32);
    let on_file = session.diagnostics(&settings_uri);
    let errors = on_file["diagnostics"].as_array().unwrap();
    assert_eq!(errors.len(), 1, "{on_file}");
    assert_eq!(errors[0]["severity"], json!(1_i32));
    let at = i64::try_from(invalid.find("\"bom\"").unwrap()).unwrap();
    assert_eq!(errors[0]["range"]["start"]["character"], json!(at), "on the value");
    session.wait_for("textDocument/publishDiagnostics", &document, |p| codes(p).len() == 2);
    let status = session.wait_for("nginx/status", &document, |_| true);
    assert_eq!(status["settings"]["health"], json!("error"));
    assert!(
        status["settings"]["message"]
            .as_str()
            .unwrap()
            .contains("ignored"),
        "{status}"
    );

    // Valid, with an editor-only key: a warning, and the rest applies.
    std::fs::write(
        &settings_path,
        "inlay-hints = {}\n[diagnostics.severity]\nsyntax = \"hint\"\n",
    )
    .unwrap();
    changed(&mut session, 2_i32);
    let on_file = session.diagnostics(&settings_uri);
    let warnings = on_file["diagnostics"].as_array().unwrap();
    assert_eq!(warnings.len(), 1, "{on_file}");
    assert_eq!(warnings[0]["severity"], json!(2_i32));
    session.wait_for("textDocument/publishDiagnostics", &document, |p| {
        codes(p) == [("bom".to_owned(), 1), ("syntax".to_owned(), 4)]
    });
    let status = session.wait_for("nginx/status", &document, |_| true);
    assert_eq!(status["settings"]["health"], json!("warning"));

    // Deleted: the diagnostics on it are cleared, and the document has no settings file.
    std::fs::remove_file(&settings_path).unwrap();
    changed(&mut session, 3_i32);
    assert_eq!(session.diagnostics(&settings_uri)["diagnostics"], json!([]));
    session.wait_for("textDocument/publishDiagnostics", &document, |p| {
        codes(p) == [("bom".to_owned(), 1), ("syntax".to_owned(), 1)]
    });
    let status = session.wait_for("nginx/status", &document, |_| true);
    assert_eq!(status["settings"], json!({ "file": null, "health": "ok" }));

    assert_eq!(session.shut_down(), 0_i32);
}

/// A workspace folder backing up several servers' configurations side by side (A133): each
/// server's settings file, one level below the folder, maps its own `/etc/nginx`, so its snippet is
/// read inside the `http` its root includes it in, and a server whose file appears later gets it.
#[cfg(unix)]
#[test]
fn nested_settings_files_are_scopes_of_their_own() {
    use std::os::unix::fs::symlink;

    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path();
    let folder_uri = format!("file://{}", dir.display());
    let write = |path: &str, text: &str| {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    let settings =
        "roots = [\"etc/nginx/nginx.conf\"]\n[path-mappings]\n\"/etc/nginx\" = \"etc/nginx\"\n";
    let main = "events {}\nhttp {\n    include /etc/nginx/sites-enabled/*;\n}\n";
    let snippet = "upstream app {\n    server 127.0.0.1:3000;\n}\nserver {\n    listen 80;\n    \
                   location / { proxy_pass http://app; }\n}\n";
    for server in ["forgejo", "npm"] {
        write(&format!("{server}/etc/nginx/nginx.conf"), main);
        write(&format!("{server}/home/{server}/nginx.conf"), snippet);
        let nginx = dir.join(server).join("etc/nginx");
        std::fs::create_dir_all(nginx.join("sites-enabled")).unwrap();
        let home = format!("../../../home/{server}/nginx.conf");
        symlink(home, nginx.join("sites-enabled/site.conf")).unwrap();
    }
    // Only forgejo has its settings file, for now.
    write("forgejo/.nginx-conf-lang.toml", settings);
    let forgejo = format!("{folder_uri}/forgejo/home/forgejo/nginx.conf");
    let npm = format!("{folder_uri}/npm/home/npm/nginx.conf");

    let capabilities = json!({ "workspace": { "didChangeWatchedFiles": {
        "dynamicRegistration": true, "relativePatternSupport": true,
    }}});
    let (mut session, _) =
        Session::start_in(&json!([folder_uri]), &capabilities, &Value::Null, Value::Null);
    session.open_uri(&forgejo, snippet);
    let published = session.diagnostics(&forgejo);
    assert_eq!(codes(&published), [], "{published}");
    let status = session.wait_for("nginx/status", &forgejo, |_| true);
    assert_eq!(
        status["settings"],
        json!({ "file": format!("{folder_uri}/forgejo/.nginx-conf-lang.toml"), "health": "ok" })
    );
    assert_eq!(
        status["roots"],
        json!([format!("{folder_uri}/forgejo/etc/nginx/nginx.conf")])
    );
    assert_eq!(status["context"]["contexts"], json!(["http"]));

    // Without a settings file of its own, npm's snippet is a root, found by the folder's scan.
    session.open_uri(&npm, snippet);
    session.wait_for("textDocument/publishDiagnostics", &npm, |p| {
        codes(p).iter().any(|(code, _)| code == "wrong-context")
    });
    // Its file appears: the snippet is read inside `http` too.
    write("npm/.nginx-conf-lang.toml", settings);
    session.notify(
        "workspace/didChangeWatchedFiles",
        json!({ "changes": [{ "uri": format!("{folder_uri}/npm/.nginx-conf-lang.toml"), "type": 1_i32 }] }),
    );
    session.wait_for("textDocument/publishDiagnostics", &npm, |p| codes(p).is_empty());
    let status = session.wait_for("nginx/status", &npm, |s| {
        s["roots"].as_array().is_some_and(|r| r.len() == 1)
    });
    assert_eq!(
        status["settings"]["file"],
        json!(format!("{folder_uri}/npm/.nginx-conf-lang.toml"))
    );
    assert_eq!(session.shut_down(), 0_i32);
}

#[test]
fn a_settings_file_created_later_or_changed_unannounced_is_read() {
    let folder = tempfile::tempdir().unwrap();
    let folder_uri = format!("file://{}", folder.path().display());
    let settings_path = folder.path().join(".nginx-conf-lang.toml");
    let settings_uri = format!("{folder_uri}/.nginx-conf-lang.toml");
    let document = format!("{folder_uri}/conf/nginx.conf");
    let capabilities = json!({ "workspace": { "didChangeWatchedFiles": {
        "dynamicRegistration": true, "relativePatternSupport": true,
    }}});
    let (mut session, _) =
        Session::start_in(&json!([folder_uri]), &capabilities, &Value::Null, Value::Null);
    session.open_uri(&document, "\u{feff}http {");
    session.wait_for("textDocument/publishDiagnostics", &document, |p| {
        codes(p) == [("bom".to_owned(), 1), ("syntax".to_owned(), 1)]
    });
    let changed = |session: &mut Session, kind: i32| {
        session.notify(
            "workspace/didChangeWatchedFiles",
            json!({ "changes": [{ "uri": settings_uri, "type": kind }] }),
        );
    };

    // Created after startup: read when the watcher reports it.
    std::fs::write(&settings_path, "diagnostics = { disabled = [\"bom\"] }\n").unwrap();
    changed(&mut session, 1_i32);
    session.wait_for("textDocument/publishDiagnostics", &document, |p| {
        codes(p) == [("syntax".to_owned(), 1)]
    });
    session.wait_for("nginx/status", &document, |s| {
        s["settings"] == json!({ "file": settings_uri, "health": "ok" })
    });

    // Changed with no event (a client that missed it): `nginx/reloadWorkspace` reads it again.
    std::fs::write(
        &settings_path,
        "[diagnostics]\ndisabled = [\"bom\"]\nseverity = { syntax = \"hint\" }\n",
    )
    .unwrap();
    assert_eq!(session.request("nginx/reloadWorkspace", Value::Null), Value::Null);
    session.wait_for("textDocument/publishDiagnostics", &document, |p| {
        codes(p) == [("syntax".to_owned(), 4)]
    });
    assert_eq!(session.shut_down(), 0_i32);
}

#[test]
fn a_settings_file_found_walking_up_outside_the_folders_is_reloaded() {
    let root = tempfile::tempdir().unwrap();
    let at = |p: &str| root.path().join(p);
    let uri = |p: &str| format!("file://{}", at(p).display());
    std::fs::create_dir_all(at("folder")).unwrap();
    std::fs::create_dir_all(at("outside/a/b")).unwrap();
    std::fs::write(
        at("outside/.nginx-conf-lang.toml"),
        "diagnostics = { disabled = [\"bom\"] }\n",
    )
    .unwrap();
    let settings_uri = uri("outside/.nginx-conf-lang.toml");
    let document = uri("outside/a/b/site.conf");

    let capabilities = json!({ "workspace": { "didChangeWatchedFiles": {
        "dynamicRegistration": true, "relativePatternSupport": true,
    }}});
    let (mut session, _) =
        Session::start_in(&json!([uri("folder")]), &capabilities, &Value::Null, Value::Null);
    session.open_uri(&document, "\u{feff}http {");
    session.wait_for("textDocument/publishDiagnostics", &document, |p| {
        codes(p) == [("syntax".to_owned(), 1)]
    });
    session.wait_for("nginx/status", &document, |s| {
        s["settings"] == json!({ "file": settings_uri, "health": "ok" })
    });

    // Changed: the walk-up's file is watched like a folder's, and read again.
    std::fs::write(at("outside/.nginx-conf-lang.toml"), "version = \"1.26\"\n").unwrap();
    session.notify(
        "workspace/didChangeWatchedFiles",
        json!({ "changes": [{ "uri": settings_uri, "type": 2_i32 }] }),
    );
    session.wait_for("textDocument/publishDiagnostics", &document, |p| {
        codes(p) == [("bom".to_owned(), 1), ("syntax".to_owned(), 1)]
    });
    assert_eq!(session.shut_down(), 0_i32);
}

#[test]
fn editor_settings_win_over_the_project_file() {
    // The file makes `syntax` a hint and turns `bom` off. The editor makes `syntax` a warning
    // and leaves `diagnostics.disabled` unset, so the file's value stays.
    let folder = tempfile::tempdir().unwrap();
    let folder_uri = format!("file://{}", folder.path().display());
    std::fs::write(
        folder.path().join(".nginx-conf-lang.toml"),
        "[diagnostics]\ndisabled = [\"bom\"]\nseverity = { syntax = \"hint\" }\n",
    )
    .unwrap();
    let document = format!("{folder_uri}/nginx.conf");
    let capabilities = json!({ "workspace": { "configuration": true } });
    let editor =
        json!({ "diagnostics": { "disabled": null, "severity": { "syntax": "warning" } } });
    let (mut session, _) =
        Session::start_in(&json!([folder_uri]), &capabilities, &Value::Null, editor);
    session.open_uri(&document, "\u{feff}http {");
    session.wait_for("textDocument/publishDiagnostics", &document, |p| {
        codes(p) == [("syntax".to_owned(), 2)]
    });
    assert_eq!(session.shut_down(), 0_i32);
}

#[test]
fn formatting_takes_the_project_files_format_keys_over_the_editors() {
    // The file sets the line width and the indentation width. The editor sets both too, and the
    // indentation style, which the file leaves unset: the file wins where it sets a key (A77).
    // The request's `FormattingOptions` are ignored.
    let folder = tempfile::tempdir().unwrap();
    let folder_uri = format!("file://{}", folder.path().display());
    std::fs::write(
        folder.path().join(".nginx-conf-lang.toml"),
        "[format]\nindent-width = 4\nline-width = 40\n",
    )
    .unwrap();
    let document = format!("{folder_uri}/nginx.conf");
    let capabilities = json!({ "workspace": { "configuration": true } });
    let editor =
        json!({ "format": { "indentStyle": "tab", "indentWidth": 2_i32, "lineWidth": 200_i32 } });
    let (mut session, _) =
        Session::start_in(&json!([folder_uri]), &capabilities, &Value::Null, editor);
    session.open_uri(&document, "server { server_name a.example.com b.example.com; }\n");
    session.wait_for("nginx/status", &document, |_| true);
    let edits = session.request(
        "textDocument/formatting",
        json!({ "textDocument": { "uri": document }, "options": { "tabSize": 8_i32, "insertSpaces": true } }),
    );
    // A tab counts 4 columns: `server_name a.example.com b.example.com;` doesn't fit in 40.
    assert_eq!(
        edits[0]["newText"],
        json!("server {\n\tserver_name a.example.com\n\t\tb.example.com;\n}\n"),
        "{edits}"
    );
    assert_eq!(session.shut_down(), 0_i32);
}

/// The labels of a completion response.
fn labels(found: &Value) -> Vec<String> {
    found
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["label"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn the_workspace_model_gives_files_their_roots_and_contexts() {
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path();
    let folder_uri = format!("file://{}", dir.display());
    let write = |path: &str, text: &str| {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write(
        "nginx.conf",
        "events {}\nhttp {\n  include conf.d/*.conf;\n  include missing.conf;\n}\n",
    );
    write("conf.d/site.conf", "server {\n  include snippets/loc.conf;\n}\n");
    write("snippets/loc.conf", "\n");
    write("conf.d/loop.conf", "include conf.d/loop.conf;\n");
    write("orphans/lone.conf", "listen 80;\n");
    let root = format!("{folder_uri}/nginx.conf");
    let snippet = format!("{folder_uri}/snippets/loc.conf");
    let lone = format!("{folder_uri}/orphans/lone.conf");
    let lp = format!("{folder_uri}/conf.d/loop.conf");

    let capabilities = json!({ "workspace": { "didChangeWatchedFiles": {
        "dynamicRegistration": true, "relativePatternSupport": true,
    }}});
    let (mut session, result) =
        Session::start_in(&json!([folder_uri]), &capabilities, &Value::Null, Value::Null);
    assert_eq!(
        result["capabilities"]["experimental"]["nginx/reloadWorkspace"],
        json!(true)
    );

    // Files that aren't open get the graph's diagnostics.
    let published = session.diagnostics(&root);
    assert_eq!(codes(&published), [("include-not-found".to_owned(), 2)]);
    assert_eq!(published["diagnostics"][0]["range"]["start"]["line"], json!(3_i32));
    let published = session.diagnostics(&lp);
    assert_eq!(codes(&published), [("include-cycle".to_owned(), 1)]);

    // A snippet included in `server` is in `http-server`: completion offers `location`, not
    // `server`.
    session.open_uri(&snippet, "\n");
    let status = session.wait_for("nginx/status", &snippet, |_| true);
    assert_eq!(status["roots"], json!([root]));
    assert_eq!(
        status["context"],
        json!({ "source": "include", "contexts": ["http-server"] })
    );
    let found = session.request(
        "textDocument/completion",
        json!({ "textDocument": { "uri": snippet }, "position": { "line": 0_i32, "character": 0_i32 } }),
    );
    let found = labels(&found);
    assert!(found.iter().any(|l| l == "location"), "{found:?}");
    assert!(!found.iter().any(|l| l == "server"), "{found:?}");

    // An orphan: no root, its context inferred.
    session.open_uri(&lone, "listen 80;\n");
    let status = session.wait_for("nginx/status", &lone, |_| true);
    assert_eq!(status["roots"], json!([]));
    assert_eq!(
        status["context"],
        json!({ "source": "inferred", "contexts": ["http-server"] })
    );

    // A request during typing rebuilds the workspace, but doesn't cut the debounce short.
    session.replace(&snippet, 2_i32, "location / {\n");
    session.request(
        "textDocument/semanticTokens/full",
        json!({ "textDocument": { "uri": snippet } }),
    );
    session.poll();
    assert!(
        !session.has_diagnostics(&snippet, 2_i32),
        "diagnostics before the debounce"
    );
    let published = session.wait_for("textDocument/publishDiagnostics", &snippet, |p| {
        p["version"] == json!(2_i32)
    });
    assert_eq!(codes(&published), [("syntax".to_owned(), 1)]);

    // A change to a file the graphs don't know changes nothing.
    session.notify(
        "workspace/didChangeWatchedFiles",
        json!({ "changes": [{ "uri": format!("{folder_uri}/README.md"), "type": 2_i32 }] }),
    );

    // The missing file appears: the watched-file event clears the warning.
    write("missing.conf", "\n");
    session.notify(
        "workspace/didChangeWatchedFiles",
        json!({ "changes": [{ "uri": format!("{folder_uri}/missing.conf"), "type": 1_i32 }] }),
    );
    let published = session.diagnostics(&root);
    assert_eq!(codes(&published), []);

    // An edit to the root moves the snippet: it now sits in a location.
    write(
        "nginx.conf",
        "events {}\nhttp {\n  server {\n    location / { include snippets/loc.conf; }\n  }\n}\n",
    );
    assert_eq!(session.request("nginx/reloadWorkspace", Value::Null), Value::Null);
    let status = session.wait_for("nginx/status", &snippet, |s| {
        s["context"]["contexts"] == json!(["http-location"])
    });
    assert_eq!(status["context"]["source"], json!("include"));
    // The loop is no longer reached: its diagnostics are cleared.
    let published = session.diagnostics(&lp);
    assert_eq!(codes(&published), []);
    assert_eq!(session.shut_down(), 0_i32);
}

#[test]
fn correctness_diagnostics_cross_files() {
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path();
    let folder_uri = format!("file://{}", dir.display());
    let write = |path: &str, text: &str| {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write("nginx.conf", "events {}\nhttp {\n  include conf.d/*.conf;\n}\n");
    write("conf.d/a.conf", "gzip on;\n");
    write("conf.d/b.conf", "gzip off;\n");
    let a = format!("{folder_uri}/conf.d/a.conf");
    let b = format!("{folder_uri}/conf.d/b.conf");
    let capabilities = json!({ "textDocument": { "publishDiagnostics": {
        "relatedInformation": true,
    }}});
    let (mut session, _) =
        Session::start_in(&json!([folder_uri]), &capabilities, &Value::Null, Value::Null);

    // A closed file: the second `gzip` of the `http` level is a duplicate, pointing at the first.
    let published = session.diagnostics(&b);
    assert_eq!(codes(&published), [("duplicate".to_owned(), 1)]);
    let related = &published["diagnostics"][0]["relatedInformation"][0];
    assert_eq!(related["location"]["uri"], json!(a));

    // Editing the first file clears it, open or not.
    session.open_uri(&a, "gzip on;\n");
    session.replace(&a, 2_i32, "\n");
    session.wait_for("textDocument/publishDiagnostics", &b, |p| {
        p["diagnostics"].as_array().is_some_and(Vec::is_empty)
    });
    session.open_uri(&b, "gzip off;\n");
    session.replace(&a, 3_i32, "gzip on;\n");
    let published = session.wait_for("textDocument/publishDiagnostics", &b, |p| {
        !p["diagnostics"].as_array().unwrap().is_empty()
    });
    assert_eq!(codes(&published), [("duplicate".to_owned(), 1)]);

    // A suppression comment in the open file.
    session.replace(&b, 2_i32, "# nginx-conf: allow(duplicate)\ngzip off;\n");
    session.wait_for("textDocument/publishDiagnostics", &b, |p| {
        p["version"] == json!(2_i32) && p["diagnostics"].as_array().is_some_and(Vec::is_empty)
    });
    assert_eq!(session.shut_down(), 0_i32);
}

#[test]
fn a_linked_folder_keeps_its_uris_and_added_folders_are_scanned() {
    let top = tempfile::tempdir().unwrap();
    let real = top.path().join("real");
    std::fs::create_dir_all(&real).unwrap();
    std::fs::create_dir_all(top.path().join("other")).unwrap();
    std::fs::write(real.join("nginx.conf"), "events {}\nhttp {\n  include a.conf;\n}\n").unwrap();
    std::fs::write(real.join("a.conf"), "gzip yes;\n").unwrap();
    std::os::unix::fs::symlink(&real, top.path().join("link")).unwrap();
    let link_uri = format!("file://{}/link", top.path().display());
    let other_uri = format!("file://{}/other", top.path().display());
    let capabilities = json!({ "workspace": { "didChangeWatchedFiles": {
        "dynamicRegistration": true, "relativePatternSupport": true,
    }}});
    let (mut session, _) =
        Session::start_in(&json!([link_uri]), &capabilities, &Value::Null, Value::Null);

    // A file that isn't open, reached through the linked folder: its URI is under the link.
    let published = session.diagnostics(&format!("{link_uri}/a.conf"));
    assert_eq!(codes(&published), [("invalid-value".to_owned(), 1)]);

    // A folder added later gets its `nginx.conf` watcher too.
    session.notify(
        "workspace/didChangeWorkspaceFolders",
        json!({ "event": { "added": [{ "uri": other_uri, "name": "other" }], "removed": [] } }),
    );
    session.request("nginx/reloadWorkspace", Value::Null);
    let scanned = session
        .requests
        .iter()
        .filter(|r| r.method == "client/registerCapability")
        .flat_map(|r| r.params["registrations"].as_array().unwrap().clone())
        .flat_map(|r| r["registerOptions"]["watchers"].as_array().unwrap().clone())
        .any(|w| {
            w["globPattern"]
                == json!({ "baseUri": format!("{other_uri}/"), "pattern": "**/nginx.conf" })
        });
    assert!(scanned, "{:?}", session.requests);
    assert_eq!(session.shut_down(), 0_i32);
}

/// The `(uri, start line, start character)` of each location in a response.
fn places(found: &Value) -> Vec<(String, u64, u64)> {
    found
        .as_array()
        .unwrap()
        .iter()
        .map(|l| {
            (
                l["uri"].as_str().unwrap().to_owned(),
                l["range"]["start"]["line"].as_u64().unwrap(),
                l["range"]["start"]["character"].as_u64().unwrap(),
            )
        })
        .collect()
}

#[test]
fn cross_references_across_files() {
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path();
    let folder_uri = format!("file://{}", dir.display());
    let write = |path: &str, text: &str| {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write(
        "nginx.conf",
        "events {}\nhttp {\n  upstream backend { server 127.0.0.1:9; }\n  map $uri $Route { default 1; }\n  include conf.d/*.conf;\n}\n",
    );
    write(
        "conf.d/site.conf",
        "server {\n  location / {\n    proxy_pass http://backend/;\n    return 200 $route$nope;\n  }\n}\n",
    );
    let root = format!("{folder_uri}/nginx.conf");
    let site = format!("{folder_uri}/conf.d/site.conf");
    let (mut session, result) =
        Session::start_in(&json!([folder_uri]), &json!({}), &Value::Null, Value::Null);
    let capabilities = &result["capabilities"];
    assert_eq!(capabilities["definitionProvider"], json!(true));
    assert_eq!(capabilities["renameProvider"]["prepareProvider"], json!(true));

    // The unknown variable, and nothing for the one `map` defines in another file.
    let published = session.diagnostics(&site);
    assert_eq!(codes(&published), [("unknown-variable".to_owned(), 1)]);
    assert_eq!(
        published["diagnostics"][0]["range"]["start"],
        json!({ "line": 3_i32, "character": 21_i32 })
    );

    let at = |uri: &str, line: u32, character: u32| json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": character } });
    // Goto definition, from a closed file's name to the root.
    session.open_uri(&site, &std::fs::read_to_string(dir.join("conf.d/site.conf")).unwrap());
    let found = session.request("textDocument/definition", at(&site, 3, 17));
    assert_eq!(places(&found), [(root.clone(), 3, 11)]);
    let found = session.request("textDocument/definition", at(&site, 2, 25));
    assert_eq!(places(&found), [(root.clone(), 2, 11)]);
    // An `include`: the files it brings in.
    session.open_uri(&root, &std::fs::read_to_string(dir.join("nginx.conf")).unwrap());
    let found = session.request("textDocument/definition", at(&root, 4, 6));
    assert_eq!(places(&found), [(site.clone(), 0, 0)]);

    // References, with and without the declaration.
    let mut params = at(&site, 3, 17);
    params["context"] = json!({ "includeDeclaration": true });
    let found = session.request("textDocument/references", params.clone());
    assert_eq!(places(&found), [(root.clone(), 3, 11), (site.clone(), 3, 15)]);
    params["context"] = json!({ "includeDeclaration": false });
    let found = session.request("textDocument/references", params);
    assert_eq!(places(&found), [(site.clone(), 3, 15)]);

    // Rename: every place, `$` kept, the name's case as typed.
    let found = session.request("textDocument/prepareRename", at(&site, 3, 17));
    assert_eq!(found["placeholder"], json!("route"));
    let mut params = at(&site, 3, 17);
    params["newName"] = json!("$path_kind");
    let edit = session.request("textDocument/rename", params);
    let changes = &edit["changes"];
    assert_eq!(changes[&root][0]["newText"], json!("path_kind"));
    assert_eq!(
        changes[&root][0]["range"]["start"],
        json!({ "line": 3_i32, "character": 12_i32 })
    );
    assert_eq!(
        changes[&site][0]["range"]["start"],
        json!({ "line": 3_i32, "character": 16_i32 })
    );
    // An embedded variable can't be renamed, and a bad name is refused.
    session.replace(&site, 2_i32, "server { return 200 $host$route; }\n");
    let refused = session.request_raw("textDocument/prepareRename", at(&site, 0, 22));
    assert!(
        refused
            .response_result
            .unwrap_err()
            .message
            .contains("nginx defines")
    );
    let mut params = at(&site, 0, 27);
    params["newName"] = json!("two words");
    assert!(
        session
            .request_raw("textDocument/rename", params)
            .response_result
            .is_err()
    );

    // Workspace symbols: servers, upstreams, named locations.
    let found = session.request("workspace/symbol", json!({ "query": "back" }));
    let names: Vec<&str> = found
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["upstream backend"]);
    assert_eq!(session.shut_down(), 0_i32);
}

#[test]
fn template_placeholders_are_coloured_and_explained() {
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path();
    let folder_uri = format!("file://{}", dir.display());
    let text = "server { listen ${NGINX_PORT}; set $mine 1; return 200 $mine$host; }\n";
    std::fs::write(dir.join("default.conf.template"), text).unwrap();
    let template = format!("{folder_uri}/default.conf.template");
    let (mut session, result) =
        Session::start_in(&json!([folder_uri]), &json!({}), &Value::Null, Value::Null);
    let legend = &result["capabilities"]["semanticTokensProvider"]["legend"]["tokenTypes"];
    let macro_type = legend
        .as_array()
        .unwrap()
        .iter()
        .position(|t| t == "macro")
        .unwrap();
    session.open_uri(&template, text);

    // `(column, length, type)` of each token: the text is one line.
    let found = session.request(
        "textDocument/semanticTokens/full",
        json!({ "textDocument": { "uri": template } }),
    );
    let data: Vec<u64> = found["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n.as_u64().unwrap())
        .collect();
    let mut column = 0;
    let macros: Vec<(u64, u64)> = data
        .chunks(5)
        .filter_map(|t| {
            column += t[1];
            (Some(t[3]) == u64::try_from(macro_type).ok()).then_some((column, t[2]))
        })
        .collect();
    // `${NGINX_PORT}` in `listen`, which compiles nothing; not `$mine` or `$host`.
    assert_eq!(macros, [(16, 13)]);

    let hover = session.request(
        "textDocument/hover",
        json!({ "textDocument": { "uri": template }, "position": { "line": 0_i32, "character": 20_i32 } }),
    );
    let value = hover["contents"]["value"].as_str().unwrap();
    assert!(value.contains("envsubst placeholder"), "{value}");
    assert_eq!(session.shut_down(), 0_i32);
}

#[test]
fn includes_and_path_arguments_link_to_their_files() {
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path();
    let folder_uri = format!("file://{}", dir.display());
    let write = |path: &str, text: &str| {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    let root_text = "events {}\nhttp {\n  include conf.d/site.conf;\n  include conf.d/*.conf;\n  \
                     include /etc/nginx/mime.types;\n  access_log /etc/nginx/logs/a.log;\n  access_log \
                     logs/a.log;\n  access_log /etc/nginx/logs/$host.log;\n  access_log \
                     /var/log/none.log;\n}\n";
    write("nginx.conf", root_text);
    write("conf.d/site.conf", "server {}\n");
    write("deploy/mime.types", "types {}\n");
    write("deploy/logs/a.log", "");
    write("logs/a.log", "");
    let root = format!("{folder_uri}/nginx.conf");
    let options = json!({ "pathMappings": { "/etc/nginx": format!("{}/deploy", dir.display()) } });
    let (mut session, result) =
        Session::start_in(&json!([folder_uri]), &json!({}), &options, Value::Null);
    assert_eq!(
        result["capabilities"]["documentLinkProvider"]["resolveProvider"],
        json!(false)
    );
    session.open_uri(&root, root_text);
    let found = session.request(
        "textDocument/documentLink",
        json!({ "textDocument": { "uri": root } }),
    );
    let links: Vec<(i64, i64, String)> = found
        .as_array()
        .unwrap()
        .iter()
        .map(|link| {
            (
                link["range"]["start"]["line"].as_i64().unwrap(),
                link["range"]["start"]["character"].as_i64().unwrap(),
                link["target"].as_str().unwrap().replace(&folder_uri, ""),
            )
        })
        .collect();
    // No link for the glob, the relative path (nginx resolves it against its compiled-in prefix),
    // the value with a variable, or the log file that isn't there.
    assert_eq!(
        links,
        [
            (2, 10, "/conf.d/site.conf".to_owned()),
            (4, 10, "/deploy/mime.types".to_owned()),
            (5, 13, "/deploy/logs/a.log".to_owned()),
        ]
    );
    assert_eq!(session.shut_down(), 0_i32);
}
