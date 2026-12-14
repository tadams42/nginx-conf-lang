//! `nginx-conf fmt` end to end: every option and exit code from `formatter.md` ("Command line").
#![expect(
    clippy::unwrap_used,
    clippy::default_numeric_fallback,
    reason = "tests"
)]

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const UGLY: &str = "http { sendfile on; }\n";
const PRETTY: &str = "http {\n    sendfile on;\n}\n";

fn run(dir: &Path, args: &[&str], stdin: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_nginx-conf"))
        .arg("fmt")
        .args(args)
        .current_dir(dir)
        .env_remove("NO_COLOR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn code(output: &Output) -> i32 { output.status.code().unwrap() }

fn stdout(output: &Output) -> String { String::from_utf8(output.stdout.clone()).unwrap() }

fn stderr(output: &Output) -> String { String::from_utf8(output.stderr.clone()).unwrap() }

fn write(dir: &Path, name: &str, text: &str) {
    let path = dir.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn read(dir: &Path, name: &str) -> String { fs::read_to_string(dir.join(name)).unwrap() }

#[test]
fn stdin_to_stdout() {
    let dir = tempfile::tempdir().unwrap();
    for args in [&[][..], &["-"][..]] {
        let output = run(dir.path(), args, UGLY);
        assert_eq!((code(&output), stdout(&output).as_str()), (0, PRETTY));
        // Unchanged input is still written out.
        let output = run(dir.path(), args, PRETTY);
        assert_eq!((code(&output), stdout(&output).as_str()), (0, PRETTY));
    }
}

#[test]
fn version() {
    let dir = tempfile::tempdir().unwrap();
    for flag in ["-V", "--version"] {
        let output = run(dir.path(), &[flag], "");
        assert_eq!(code(&output), 0);
        // The same as `nginx-conf --version` (A105): the version line, then the nginx range.
        let out = stdout(&output);
        let mut lines = out.lines();
        assert_eq!(lines.next(), Some(concat!("nginx-conf ", env!("NGINX_CONF_VERSION"))));
        assert!(lines.next().is_some_and(|l| l.starts_with("nginx ")), "{out}");
        assert_eq!(lines.next(), None);
    }
}

#[test]
fn syntax_errors_exit_2_and_print_nothing_on_stdout() {
    let dir = tempfile::tempdir().unwrap();
    let output = run(
        dir.path(),
        &["--stdin-filepath", "site.conf"],
        "http {\n  listen 80\n",
    );
    assert_eq!(code(&output), 2);
    assert_eq!(stdout(&output), "");
    assert_eq!(
        stderr(&output),
        "site.conf:2:12: error: unexpected end of file, expecting \";\" or \"}\"\n\
         site.conf:3:1: error: unexpected end of file, expecting \"}\"\n\
         site.conf:1:6: note: this block is not closed\n"
    );

    let output = run(dir.path(), &[], "}\n");
    assert_eq!(stderr(&output), "<stdin>:1:1: error: unexpected \"}\"\n");
}

#[test]
fn check_and_diff_on_stdin() {
    let dir = tempfile::tempdir().unwrap();
    let output = run(dir.path(), &["--check", "--stdin-filepath", "a.conf"], UGLY);
    assert_eq!((code(&output), stdout(&output).as_str()), (1, "a.conf\n"));
    let output = run(dir.path(), &["--check"], PRETTY);
    assert_eq!((code(&output), stdout(&output).as_str()), (0, ""));

    let output = run(dir.path(), &["--diff", "--color", "never"], UGLY);
    assert_eq!(code(&output), 1);
    assert_eq!(
        stdout(&output),
        "--- <stdin>\n+++ <stdin>\n@@ -1 +1,3 @@\n-http { sendfile on; }\n+http {\n+    sendfile \
         on;\n+}\n"
    );
    let output = run(dir.path(), &["--diff", "--color", "always"], UGLY);
    assert!(stdout(&output).contains("\x1b[32m+    sendfile on;\x1b[0m\n"));
    // Not a terminal, so `auto` means no color.
    let output = run(dir.path(), &["--diff"], UGLY);
    assert!(!stdout(&output).contains('\x1b'));
}

#[test]
fn writes_files_in_place_keeping_permissions() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "a.conf", UGLY);
    write(dir.path(), "b.conf", PRETTY);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.path().join("a.conf");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    }
    let output = run(dir.path(), &["a.conf", "b.conf"], "");
    assert_eq!(code(&output), 0);
    assert_eq!(stderr(&output), "formatted a.conf\n");
    assert_eq!(read(dir.path(), "a.conf"), PRETTY);
    assert_eq!(read(dir.path(), "b.conf"), PRETTY);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(dir.path().join("a.conf"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o640);
    }
    // No temporary files left behind.
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);

    write(dir.path(), "a.conf", UGLY);
    let output = run(dir.path(), &["-q", "a.conf"], "");
    assert_eq!((code(&output), stderr(&output).as_str()), (0, ""));
}

#[test]
fn check_and_diff_leave_files_alone() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "a.conf", UGLY);
    write(dir.path(), "b.conf", PRETTY);
    let output = run(dir.path(), &["--check", "a.conf", "b.conf"], "");
    assert_eq!((code(&output), stdout(&output).as_str()), (1, "a.conf\n"));
    let output = run(dir.path(), &["--check", "-q", "a.conf"], "");
    assert_eq!((code(&output), stdout(&output).as_str()), (1, ""));
    let output = run(dir.path(), &["--diff", "a.conf"], "");
    assert_eq!(code(&output), 1);
    assert!(stdout(&output).starts_with("--- a.conf\n+++ a.conf\n"));
    assert_eq!(read(dir.path(), "a.conf"), UGLY);
    let output = run(dir.path(), &["--check", "b.conf"], "");
    assert_eq!((code(&output), stdout(&output).as_str()), (0, ""));
}

#[test]
fn every_input_is_tried_and_the_highest_exit_code_wins() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "a.conf", UGLY);
    write(dir.path(), "broken.conf", "http {\n");
    fs::write(dir.path().join("latin1.conf"), b"# caf\xe9\nhttp {}\n").unwrap();
    write(dir.path(), "z.conf", UGLY);
    let output = run(
        dir.path(),
        &[
            "--check",
            "a.conf",
            "broken.conf",
            "latin1.conf",
            "missing.conf",
            "z.conf",
        ],
        "",
    );
    assert_eq!(code(&output), 2);
    assert_eq!(stdout(&output), "a.conf\nz.conf\n");
    let errors = stderr(&output);
    assert!(
        errors.contains("broken.conf:2:1: error: unexpected end of file"),
        "{errors}"
    );
    assert!(errors.contains("latin1.conf: error: not valid UTF-8"), "{errors}");
    assert!(errors.contains("missing.conf: error: "), "{errors}");

    // Without --check, the good files are still written.
    let output = run(dir.path(), &["a.conf", "broken.conf", "z.conf"], "");
    assert_eq!(code(&output), 2);
    assert_eq!(read(dir.path(), "a.conf"), PRETTY);
    assert_eq!(read(dir.path(), "z.conf"), PRETTY);
    assert_eq!(read(dir.path(), "broken.conf"), "http {\n");
}

#[test]
fn directories_are_searched_for_nginx_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for name in [
        "etc/nginx.conf",
        "etc/site.conf",
        "etc/app.nginx",
        "etc/default.conf.template",
        "etc/conf.d/proxy",
        "etc/sites-available/example",
        "etc/snippets/ssl",
        "etc/notes.txt",
        "etc/mime.types",
        "etc/ignored/x.conf",
        "etc/.hidden.conf",
    ] {
        write(root, name, UGLY);
    }
    // A .gitignore counts inside a git repository.
    fs::create_dir(root.join(".git")).unwrap();
    write(root, ".gitignore", "ignored/\n");
    // A link in sites-enabled: its target is formatted once, and the link stays a link.
    #[cfg(unix)]
    {
        fs::create_dir_all(root.join("etc/sites-enabled")).unwrap();
        let link = root.join("etc/sites-enabled/example");
        std::os::unix::fs::symlink("../sites-available/example", link).unwrap();
    }

    let output = run(root, &["--check", "etc"], "");
    assert_eq!(code(&output), 1);
    assert_eq!(
        stdout(&output),
        "etc/app.nginx\netc/conf.d/proxy\netc/default.conf.template\netc/nginx.conf\netc/site.conf\n\
         etc/sites-available/example\netc/snippets/ssl\n"
    );

    // A file named explicitly is formatted whatever its name.
    let output = run(root, &["--check", "etc/notes.txt"], "");
    assert_eq!((code(&output), stdout(&output).as_str()), (1, "etc/notes.txt\n"));

    let output = run(root, &["etc"], "");
    assert_eq!(code(&output), 0);
    assert_eq!(read(root, "etc/sites-available/example"), PRETTY);
    assert_eq!(read(root, "etc/notes.txt"), UGLY);
    assert_eq!(read(root, "etc/ignored/x.conf"), UGLY);
    #[cfg(unix)]
    assert!(
        fs::symlink_metadata(root.join("etc/sites-enabled/example"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

#[cfg(unix)]
#[test]
fn linked_directories_are_searched_once() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "real/x.conf", UGLY);
    fs::create_dir(root.join("top")).unwrap();
    std::os::unix::fs::symlink("../real", root.join("top/linked")).unwrap();
    std::os::unix::fs::symlink("../real", root.join("top/again")).unwrap();

    let output = run(root, &["--check", "top"], "");
    assert_eq!((code(&output), stdout(&output).as_str()), (1, "top/again/x.conf\n"));

    // A link back up the tree is a loop: reported, and the files around it are still formatted.
    std::os::unix::fs::symlink("..", root.join("real/loop")).unwrap();
    let output = run(root, &["top"], "");
    assert_eq!(code(&output), 2, "{}", stderr(&output));
    assert_eq!(read(root, "real/x.conf"), PRETTY);
}

#[test]
fn option_flags_and_settings_files() {
    let dir = tempfile::tempdir().unwrap();
    let tabs = "http {\n\tsendfile on;\n}\n";
    // The flags.
    let output = run(dir.path(), &["--indent-style", "tab", "--no-config"], UGLY);
    assert_eq!((code(&output), stdout(&output).as_str()), (0, tabs));
    let output = run(dir.path(), &["--indent-width", "2", "--no-config"], UGLY);
    assert_eq!(stdout(&output), "http {\n  sendfile on;\n}\n");
    for bad in [
        &["--indent-width", "0"][..],
        &["--indent-width", "9"][..],
        &["--line-width", "39"][..],
        &["--line-width", "321"][..],
        &["--indent-style", "tabs"][..],
        &["--config", "x.json", "--no-config"][..],
    ] {
        assert_eq!(code(&run(dir.path(), bad, "")), 2, "{bad:?}");
    }

    // The nearest `nginx-conf-lang.json` walking up from each file, up to the git root (D56).
    write(dir.path(), ".git/HEAD", "");
    write(
        dir.path(),
        "nginx-conf-lang.json",
        r#"{ "format": { "indentStyle": "tab" } }"#,
    );
    write(dir.path(), "a/site.conf", UGLY);
    write(dir.path(), "b/nginx-conf-lang.json", "// no format keys\n{}");
    write(dir.path(), "b/site.conf", UGLY);
    let output = run(dir.path(), &["--check", "a/site.conf", "b/site.conf"], "");
    assert_eq!(stdout(&output), "a/site.conf\nb/site.conf\n");
    let output = run(dir.path(), &["a", "b"], "");
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert_eq!(read(dir.path(), "a/site.conf"), tabs);
    assert_eq!(read(dir.path(), "b/site.conf"), PRETTY);
    // A flag overrides the file, `--no-config` ignores it, `--config` replaces the lookup.
    write(dir.path(), "a/site.conf", UGLY);
    let output = run(dir.path(), &["--indent-style", "space", "a/site.conf"], "");
    assert_eq!(
        (code(&output), read(dir.path(), "a/site.conf")),
        (0, PRETTY.to_owned())
    );
    let output = run(dir.path(), &["--no-config", "-"], tabs);
    assert_eq!(stdout(&output), PRETTY);
    let output = run(dir.path(), &["--config", "nginx-conf-lang.json", "b/site.conf"], "");
    assert_eq!((code(&output), read(dir.path(), "b/site.conf")), (0, tabs.to_owned()));
    // Stdin is looked up from `--stdin-filepath`, or the current directory.
    let output = run(dir.path(), &["--stdin-filepath", "b/x.conf"], tabs);
    assert_eq!(stdout(&output), PRETTY);
    let output = run(dir.path(), &[], UGLY);
    assert_eq!(stdout(&output), tabs);
}

#[cfg(unix)]
#[test]
fn stdin_named_through_a_link_gets_the_settings_of_where_it_leads() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let tabs = "http {\n\tsendfile on;\n}\n";
    write(root, ".git/HEAD", "");
    write(
        root,
        "real/nginx-conf-lang.json",
        r#"{ "format": { "indentStyle": "tab" } }"#,
    );
    write(root, "real/sub/site.conf", UGLY);
    fs::create_dir_all(root.join("enabled")).unwrap();
    std::os::unix::fs::symlink("../real/sub/site.conf", root.join("enabled/site.conf")).unwrap();
    fs::create_dir_all(root.join("elsewhere")).unwrap();
    std::os::unix::fs::symlink("../real/sub", root.join("elsewhere/sub")).unwrap();
    // A link to a file, and a file not written yet in a linked directory: both walk up from the
    // real directory, as formatting the real file does (A86).
    for name in ["enabled/site.conf", "elsewhere/sub/new.conf"] {
        let output = run(root, &["--stdin-filepath", name], UGLY);
        assert_eq!(stdout(&output), tabs, "{name}: {}", stderr(&output));
    }
    let output = run(root, &["--stdin-filepath", "nowhere/x.conf"], UGLY);
    assert_eq!(stdout(&output), PRETTY);
}

#[test]
fn an_invalid_settings_file_fails_the_files_it_covers() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), ".git/HEAD", "");
    write(
        dir.path(),
        "bad/nginx-conf-lang.json",
        "{\n  \"format\": { \"lineWidth\": 400 }\n}\n",
    );
    write(dir.path(), "bad/a.conf", UGLY);
    write(dir.path(), "bad/b.conf", UGLY);
    write(dir.path(), "good/a.conf", UGLY);
    let output = run(dir.path(), &["bad", "good"], "");
    assert_eq!(code(&output), 2);
    let settings = dir.path().join("bad/nginx-conf-lang.json");
    let settings = settings.display();
    // The file's errors once, then each file it covers.
    assert_eq!(
        stderr(&output),
        format!(
            "{settings}:2:28: error: 400 is out of range, expected 40 to 320\n\
             bad/a.conf: error: not formatted, {settings} has errors\n\
             bad/b.conf: error: not formatted, {settings} has errors\n\
             formatted good/a.conf\n"
        )
    );
    assert_eq!(read(dir.path(), "bad/a.conf"), UGLY);
    assert_eq!(read(dir.path(), "good/a.conf"), PRETTY);
    // `--no-config` doesn't read it; an unreadable `--config` fails every input.
    assert_eq!(code(&run(dir.path(), &["--no-config", "--check", "bad"], "")), 1);
    let output = run(dir.path(), &["--config", "missing.json", "good"], "");
    assert_eq!(code(&output), 2);
    assert!(
        stderr(&output).starts_with("missing.json: error: can't read: "),
        "{}",
        stderr(&output)
    );
}

#[test]
fn a_link_gets_the_settings_of_the_file_it_leads_to() {
    // A86: `sites-enabled/x` is formatted with the settings that cover `sites-available/x`.
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), ".git/HEAD", "");
    write(
        dir.path(),
        "nginx-conf-lang.json",
        r#"{ "format": { "indentStyle": "tab" } }"#,
    );
    write(dir.path(), "sites-available/x", UGLY);
    write(dir.path(), "sites-enabled/nginx-conf-lang.json", "{}");
    std::os::unix::fs::symlink("../sites-available/x", dir.path().join("sites-enabled/x")).unwrap();
    let output = run(dir.path(), &["sites-enabled/x"], "");
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert_eq!(read(dir.path(), "sites-available/x"), "http {\n\tsendfile on;\n}\n");
}
