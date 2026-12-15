//! `nginx-conf check` end to end: the flags, formats and exit codes of `cli.md`.
#![expect(
    clippy::unwrap_used,
    clippy::default_numeric_fallback,
    reason = "tests"
)]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn run(dir: &Path, args: &[&str]) -> Output { run_in(dir, args, None) }

/// `nginx-conf check` in `dir`, with `GITHUB_WORKSPACE` set to `workspace` or, as outside CI,
/// unset (CI sets it for the tests too).
fn run_in(dir: &Path, args: &[&str], workspace: Option<&Path>) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_nginx-conf"));
    command
        .arg("check")
        .args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .env_remove("GITHUB_WORKSPACE");
    if let Some(workspace) = workspace {
        command.env("GITHUB_WORKSPACE", workspace);
    }
    command.output().unwrap()
}

fn code(output: &Output) -> i32 { output.status.code().unwrap() }

fn stdout(output: &Output) -> String { String::from_utf8(output.stdout.clone()).unwrap() }

fn stderr(output: &Output) -> String { String::from_utf8(output.stderr.clone()).unwrap() }

/// A temporary directory with the given files, each `(relative path, contents)`. A `.git`
/// directory stops the settings lookup there, so no file above the test leaks in.
fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join(".git")).unwrap();
    for (path, text) in files {
        let path = dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    dir
}

const BROKEN: &str = "events {}\nhttp {\n  gzipp on;\n  include conf.d/*.conf;\n}\n";

#[test]
fn roots_are_discovered_and_what_they_reach_is_checked() {
    let dir = tree(&[
        ("nginx.conf", BROKEN),
        ("conf.d/a.conf", "server { sendfile maybe; }\n"),
        // No root reaches it: not checked (A112), but named (A121).
        ("snippets/orphan.conf", "gzip a b c;\n"),
        // Neither, and not a file the editor takes for nginx: not named either.
        ("supervisord.conf", "[program:x]\n"),
        // The editor takes it for nginx by its name, but it isn't (A125): not named either.
        ("supervisor/conf.d/app.conf", "[program:app]\ncommand=/usr/bin/app\n"),
    ]);
    let output = run(dir.path(), &[]);
    assert_eq!(code(&output), 1);
    expect_test::expect![[r#"
        conf.d/a.conf:1:19: error[invalid-value]: invalid value "maybe" in "sendfile" directive, it must be "on" or "off"
        nginx.conf:3:3: error[unknown-directive]: unknown directive "gzipp", did you mean "gzip"?
    "#]]
    .assert_eq(&stdout(&output));
    assert_eq!(
        stderr(&output),
        "1 file was not checked: snippets/orphan.conf (no root reaches it)\n2 errors\n"
    );
}

#[test]
fn a_clean_configuration_prints_nothing() {
    let dir = tree(&[("nginx.conf", "events {}\nhttp {\n  gzip on;\n}\n")]);
    let output = run(dir.path(), &[]);
    assert_eq!(
        (code(&output), stdout(&output), stderr(&output)),
        (0, String::new(), String::new())
    );
}

#[test]
fn no_root_is_a_usage_error() {
    let dir = tree(&[("conf.d/a.conf", "server {}\n")]);
    let output = run(dir.path(), &[]);
    assert_eq!(code(&output), 2);
    assert!(
        stderr(&output).contains("no nginx.conf found under"),
        "{}",
        stderr(&output)
    );
    let output = run(dir.path(), &["missing.conf"]);
    assert_eq!(code(&output), 2);
    assert!(
        stderr(&output).contains("missing.conf: error: no such file"),
        "{}",
        stderr(&output)
    );
    let output = run(dir.path(), &["conf.d"]);
    assert_eq!(code(&output), 2);
    assert!(
        stderr(&output).contains("conf.d: error: a directory, not a file"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn paths_are_checked_as_the_editor_checks_them() {
    let dir = tree(&[
        (
            "nginx.conf",
            "events {}\nhttp {\n  include conf.d/*.conf;\n  gzipp on;\n}\n",
        ),
        ("conf.d/site.conf", "server { listen 80; sendfile maybe; }\n"),
        ("snippets/lone.conf", "listen 80;\nlocation / { gzip maybe; }\n"),
        ("other/main.conf", "events {}\nhttp { gzip maybe; }\n"),
    ]);
    // A122: a root reaching the file gives its context, and only the file's findings are shown.
    let output = run(dir.path(), &["conf.d/site.conf"]);
    expect_test::expect![[r#"
        conf.d/site.conf:1:30: error[invalid-value]: invalid value "maybe" in "sendfile" directive, it must be "on" or "off"
    "#]]
    .assert_eq(&stdout(&output));
    // One no root reaches is checked alone, in its inferred context: `server`, from `listen` and
    // `location`.
    let output = run(dir.path(), &["snippets/lone.conf"]);
    expect_test::expect![[r#"
        snippets/lone.conf:2:19: error[invalid-value]: invalid value "maybe" in "gzip" directive, it must be "on" or "off"
    "#]]
    .assert_eq(&stdout(&output));
    // A root, or a file whose own top level is `main`, has all it reaches checked.
    let output = run(dir.path(), &["nginx.conf", "other/main.conf"]);
    expect_test::expect![[r#"
        conf.d/site.conf:1:30: error[invalid-value]: invalid value "maybe" in "sendfile" directive, it must be "on" or "off"
        nginx.conf:4:3: error[unknown-directive]: unknown directive "gzipp", did you mean "gzip"?
        other/main.conf:2:13: error[invalid-value]: invalid value "maybe" in "gzip" directive, it must be "on" or "off"
    "#]]
    .assert_eq(&stdout(&output));
    // A113: a `--root` is a main configuration whatever it holds, so `server` is out of place.
    let output = run(dir.path(), &["--root", "conf.d/site.conf"]);
    assert_eq!(code(&output), 1);
    assert!(stdout(&output).starts_with("conf.d/site.conf:1:1: error[wrong-context]"));
    // With `--root`, nothing is discovered: a PATH it doesn't reach is checked alone.
    let output = run(dir.path(), &["--root", "other/main.conf", "conf.d/site.conf"]);
    expect_test::expect![[r#"
        conf.d/site.conf:1:30: error[invalid-value]: invalid value "maybe" in "sendfile" directive, it must be "on" or "off"
        other/main.conf:2:13: error[invalid-value]: invalid value "maybe" in "gzip" directive, it must be "on" or "off"
    "#]]
    .assert_eq(&stdout(&output));
    assert_eq!(code(&run(dir.path(), &["none.conf"])), 2);

    // A125: a file that isn't nginx configuration is named, not checked, unless a pragma says
    // what it is.
    fs::write(dir.path().join("vhost.conf"), "<VirtualHost *:80>\n</VirtualHost>\n").unwrap();
    let output = run(dir.path(), &["vhost.conf"]);
    assert_eq!((code(&output), stdout(&output)), (0, String::new()));
    assert_eq!(
        stderr(&output),
        "1 file was not checked: vhost.conf (doesn't look like nginx configuration)\n"
    );
    fs::write(
        dir.path().join("vhost.conf"),
        "# nginx-conf: context=server\nListen 80;\n",
    )
    .unwrap();
    let output = run(dir.path(), &["vhost.conf"]);
    assert!(stdout(&output).starts_with("vhost.conf:2:1: error[unknown-directive]"));

    // What the root's include graph found is shown with the file's own: it says why
    // `$requets_uri` goes unreported (A106, A121).
    let dir = tree(&[
        (
            "nginx.conf",
            "events {}\nhttp {\n  include /etc/nginx/missing.conf;\n  include conf.d/*.conf;\n}\n",
        ),
        ("conf.d/site.conf", "server { return 200 $requets_uri; }\n"),
    ]);
    let output = run(dir.path(), &["conf.d/site.conf"]);
    let shown = stdout(&output);
    assert_eq!(shown.lines().count(), 1, "{shown}");
    assert!(shown.starts_with("nginx.conf:3:3: info[root-unmapped]"), "{shown}");
    assert!(shown.contains("`unknown-variable`"), "{shown}");
}

#[test]
fn deny_sets_what_fails_and_what_is_printed() {
    let dir = tree(&[(
        "nginx.conf",
        "events {}\nhttp {\n  server {\n    try_files $uri @gone;\n  }\n}\n# nginx-conf: allow(arity)\n",
    )]);
    // A warning is printed but doesn't fail the run; the hint isn't printed (A111).
    let output = run(dir.path(), &[]);
    assert_eq!(code(&output), 0);
    expect_test::expect![[r#"
        nginx.conf:4:20: warning[unknown-named-location]: named location "@gone" is not defined in this server
    "#]]
    .assert_eq(&stdout(&output));
    assert_eq!(stderr(&output), "1 warning\n");
    assert_eq!(code(&run(dir.path(), &["--deny", "warning"])), 1);
    let output = run(dir.path(), &["--deny", "hint"]);
    assert_eq!(code(&output), 1);
    assert!(stdout(&output).contains("hint[unused-suppression]"));
    assert_eq!(stderr(&output), "1 warning, 1 hint\n");
}

#[test]
fn the_settings_file_is_read_and_flags_override_it() {
    let dir = tree(&[
        (
            ".nginx-conf-lang.toml",
            "[diagnostics]\ndisabled = [\"unknown-directive\"]\n",
        ),
        ("nginx.conf", BROKEN),
        ("sub/x.txt", ""),
    ]);
    assert_eq!(code(&run(dir.path(), &[])), 0);
    assert_eq!(code(&run(dir.path(), &["--no-config"])), 1);
    // Found walking up from the current directory, so roots named from a subdirectory see it.
    assert_eq!(code(&run(&dir.path().join("sub"), &["../nginx.conf"])), 0);
    // `--config` names another file, read as TOML whatever its name.
    fs::write(dir.path().join("strict.toml"), "").unwrap();
    assert_eq!(code(&run(dir.path(), &["--config", "strict.toml"])), 1);
    fs::write(
        dir.path().join("lenient.conf"),
        "[diagnostics]\ndisabled = [\"unknown-directive\"]\n",
    )
    .unwrap();
    assert_eq!(code(&run(dir.path(), &["--config", "lenient.conf"])), 0);
}

/// `.nginx-conf-lang.toml` is the only name read, and `--config` reads any path as TOML, so a
/// JSON file fails to parse like any broken file.
#[test]
fn only_the_one_name_is_read() {
    let dir = tree(&[
        (
            "nginx-conf-lang.toml",
            "[diagnostics]\ndisabled = [\"unknown-directive\"]\n",
        ),
        ("strict.json", "{}"),
        ("nginx.conf", BROKEN),
    ]);
    assert_eq!(code(&run(dir.path(), &[])), 1);
    let output = run(dir.path(), &["--config", "strict.json"]);
    assert_eq!(code(&output), 2);
    assert!(stderr(&output).contains("strict.json:1:"), "{}", stderr(&output));
}

#[test]
fn a_broken_settings_file_stops_the_run() {
    let dir = tree(&[
        (".nginx-conf-lang.toml", "roots = 1\n"),
        ("nginx.conf", "events {}\n"),
    ]);
    let output = run(dir.path(), &[]);
    assert_eq!(code(&output), 2);
    assert!(
        stderr(&output).contains(".nginx-conf-lang.toml:1:"),
        "{}",
        stderr(&output)
    );
    let output = run(dir.path(), &["--config", "none.toml"]);
    assert_eq!(code(&output), 2);
    assert!(stderr(&output).contains("can't read"), "{}", stderr(&output));
}

/// The `roots` setting replaces the scan, so a snippet named `nginx.conf` that the listed root
/// includes is checked in its include site's context, not as a root; `--root` replaces the setting.
#[test]
fn the_roots_setting_replaces_the_scan() {
    let dir = tree(&[
        (".nginx-conf-lang.toml", "roots = [\"etc/nginx.conf\"]\n"),
        (
            "etc/nginx.conf",
            "events {}\nhttp {\n  include ../site/nginx.conf;\n}\n",
        ),
        ("site/nginx.conf", "server { listen 80; }\n"),
    ]);
    let output = run(dir.path(), &[]);
    assert_eq!(code(&output), 0, "{}", stdout(&output));
    let output = run(dir.path(), &["site/nginx.conf"]);
    assert_eq!(code(&output), 0, "{}", stdout(&output));
    let output = run(dir.path(), &["--root", "site/nginx.conf"]);
    assert_eq!(code(&output), 1);
    assert!(
        stdout(&output).contains("error[wrong-context]"),
        "{}",
        stdout(&output)
    );
}

#[test]
fn path_mappings_map_absolute_includes() {
    let dir = tree(&[
        (
            "nginx.conf",
            "events {}\nhttp {\n  include /etc/nginx/conf.d/*.conf;\n}\n",
        ),
        ("deploy/conf.d/a.conf", "gzip maybe;\n"),
    ]);
    // Unmapped, the include reaches nothing. The hint saying so is printed though below the
    // threshold, since it says what goes unchecked (A121).
    let output = run(dir.path(), &[]);
    assert_eq!(code(&output), 0);
    assert!(stdout(&output).starts_with("nginx.conf:3:3: info[root-unmapped]"));
    assert!(stderr(&output).contains("not checked: deploy/conf.d/a.conf"));
    let output = run(dir.path(), &["--path-mapping", "/etc/nginx=deploy"]);
    assert_eq!(code(&output), 1);
    assert!(stdout(&output).starts_with("deploy/conf.d/a.conf:1:6: error[invalid-value]"));
    let output = run(dir.path(), &["--path-mapping", "etc=deploy"]);
    assert_eq!(code(&output), 2);
    let output = run(dir.path(), &["--path-mapping", "/etc/nginx"]);
    assert_eq!(code(&output), 2);
}

#[test]
fn json_output_has_positions_and_related_places() {
    let dir = tree(&[("nginx.conf", "events {}\nhttp {\n  gzip on;\n  gzip off;\n}\n")]);
    let output = run(dir.path(), &["--format", "json"]);
    assert_eq!(code(&output), 1);
    let value: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
    expect_test::expect![[r#"
        {
          "diagnostics": [
            {
              "code": "duplicate",
              "column": 3,
              "endColumn": 7,
              "endLine": 4,
              "file": "nginx.conf",
              "line": 4,
              "message": "\"gzip\" directive is duplicate",
              "related": [
                {
                  "column": 3,
                  "endColumn": 7,
                  "endLine": 3,
                  "file": "nginx.conf",
                  "line": 3,
                  "message": "the first \"gzip\""
                }
              ],
              "severity": "error"
            }
          ],
          "skipped": []
        }"#]]
    .assert_eq(&serde_json::to_string_pretty(&value).unwrap());
    // No summary on stderr, and clean is empty lists.
    assert_eq!(stderr(&output), "");
    let dir = tree(&[("nginx.conf", "events {}\n"), ("conf.d/x.conf", "")]);
    let value: serde_json::Value =
        serde_json::from_str(&stdout(&run(dir.path(), &["--format", "json"]))).unwrap();
    assert_eq!(
        value,
        serde_json::json!({
            "diagnostics": [],
            "skipped": [{ "file": "conf.d/x.conf", "reason": "unreached" }],
        })
    );
}

#[test]
fn github_output_is_workflow_commands() {
    let dir = tree(&[(
        "nginx.conf",
        "events {}\nhttp {\n  gzip on;\n  gzip off;\n  server { try_files $uri @gone; }\n}\n",
    )]);
    let output = run(dir.path(), &["--format", "github"]);
    expect_test::expect![[r#"
        ::error file=nginx.conf,line=4,col=3,endLine=4,endColumn=7,title=nginx-conf duplicate::"gzip" directive is duplicate (the first is at nginx.conf:3)
        ::warning file=nginx.conf,line=5,col=27,endLine=5,endColumn=32,title=nginx-conf unknown-named-location::named location "@gone" is not defined in this server
    "#]]
    .assert_eq(&stdout(&output));
    assert_eq!(stderr(&output), "");
}

#[test]
fn github_paths_are_relative_to_the_workspace() {
    let dir = tree(&[("deploy/nginx.conf", "events {}\ngzipp on;\n")]);
    let deploy = dir.path().join("deploy");
    let output = run_in(&deploy, &["--format", "github"], Some(dir.path()));
    assert!(
        stdout(&output).starts_with("::error file=deploy/nginx.conf,line=2,"),
        "{}",
        stdout(&output)
    );
    // The other formats stay relative to the current directory.
    let output = run_in(&deploy, &[], Some(dir.path()));
    assert!(stdout(&output).starts_with("nginx.conf:2:1:"), "{}", stdout(&output));
}

#[test]
fn a_root_that_cant_be_read_is_an_error() {
    let dir = tree(&[]);
    fs::write(dir.path().join("nginx.conf"), b"\xff\xfe events {}\n").unwrap();
    let output = run(dir.path(), &[]);
    assert_eq!(code(&output), 2);
    assert_eq!(stderr(&output), "nginx.conf: error: can't read: not UTF-8\n");
}

/// One snippet of a server's backed-up configuration, under its home directory: a top-level
/// `upstream` and `server`, so only `http` takes it. `sendfile maybe` is an error everywhere.
#[cfg(unix)]
const SNIPPET: &str = "upstream app {\n    server 127.0.0.1:3000;\n}\nserver {\n    listen 80;\n    \
                       sendfile maybe;\n    location / { proxy_pass http://app; }\n}\n";

/// A repository backing up several servers' configurations side by side, each with its own
/// settings file mapping its own `/etc/nginx` (A133): `sites-enabled` links, through
/// `sites-available`, to a snippet named `nginx.conf`.
#[cfg(unix)]
fn hosted() -> tempfile::TempDir {
    use std::os::unix::fs::symlink;

    let main = "events {}\nhttp {\n    include /etc/nginx/sites-enabled/*;\n}\n";
    let settings = |extra: &str| {
        format!(
            "roots = [\"etc/nginx/nginx.conf\"]\n{extra}[path-mappings]\n\"/etc/nginx\" = \
             \"etc/nginx\"\n"
        )
    };
    let forgejo = settings("");
    let npm = settings("[diagnostics]\ndisabled = [\"invalid-value\"]\n");
    // npm's root also includes a snippet shared at the top, outside its scope.
    let npm_main = "events {}\nhttp {\n    include ../../../shared/gzip.conf;\n    include \
                    /etc/nginx/sites-enabled/*;\n}\n";
    let dir = tree(&[
        ("forgejo/.nginx-conf-lang.toml", &forgejo),
        ("forgejo/etc/nginx/nginx.conf", main),
        ("forgejo/home/tellus/forgejo/nginx.conf", SNIPPET),
        ("npm/.nginx-conf-lang.toml", &npm),
        ("npm/etc/nginx/nginx.conf", npm_main),
        ("npm/home/tellus/npm/nginx.conf", SNIPPET),
        ("shared/gzip.conf", "gzip on;\nsendfile maybe;\n"),
    ]);
    for server in ["forgejo", "npm"] {
        let nginx = dir.path().join(server).join("etc/nginx");
        fs::create_dir_all(nginx.join("sites-available")).unwrap();
        fs::create_dir_all(nginx.join("sites-enabled")).unwrap();
        let site = format!("{server}.conf");
        let home = format!("../../../home/tellus/{server}/nginx.conf");
        symlink(home, nginx.join("sites-available").join(&site)).unwrap();
        let available = format!("../sites-available/{site}");
        symlink(available, nginx.join("sites-enabled").join(&site)).unwrap();
    }
    dir
}

/// Each settings file below the current directory is a scope of its own (A133): its `roots` and
/// `pathMappings` decide there, so the snippet is checked inside `http`, not as a root, and its
/// diagnostics follow its own scope's settings: npm's turn `invalid-value` off in npm's files,
/// not in the shared one its root includes (A137).
#[cfg(unix)]
#[test]
fn nested_settings_files_are_scopes_of_their_own() {
    let dir = hosted();
    let output = run(dir.path(), &[]);
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    expect_test::expect![[r#"
        forgejo/home/tellus/forgejo/nginx.conf:6:14: error[invalid-value]: invalid value "maybe" in "sendfile" directive, it must be "on" or "off"
        shared/gzip.conf:2:10: error[invalid-value]: invalid value "maybe" in "sendfile" directive, it must be "on" or "off"
    "#]]
    .assert_eq(&stdout(&output));
    assert_eq!(stderr(&output), "2 errors\n");

    // From inside one server's directory, as before: its file is found walking up.
    let output = run(&dir.path().join("forgejo"), &[]);
    expect_test::expect![[r#"
        home/tellus/forgejo/nginx.conf:6:14: error[invalid-value]: invalid value "maybe" in "sendfile" directive, it must be "on" or "off"
    "#]]
    .assert_eq(&stdout(&output));

    // `--root` describes one configuration: no nested file is looked for, and the snippet, as
    // a root, is `main`.
    let output = run(dir.path(), &["--root", "npm/home/tellus/npm/nginx.conf"]);
    assert!(
        stdout(&output).contains("error[wrong-context]"),
        "{}",
        stdout(&output)
    );

    // A nested file with an error stops the run, as the current directory's does.
    fs::write(dir.path().join("npm/.nginx-conf-lang.toml"), "roots = 1\n").unwrap();
    let output = run(dir.path(), &[]);
    assert_eq!(code(&output), 2);
    let npm = dir.path().join("npm/.nginx-conf-lang.toml");
    assert!(
        stderr(&output).starts_with(&format!("{}:1:9: error:", npm.display())),
        "{}",
        stderr(&output)
    );
}
