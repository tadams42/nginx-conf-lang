# Corpus

Real nginx configurations, vendored as test data. Every file must parse without errors
(`crates/nginx-conf-lang/tests/corpus.rs`), and from S6 on format idempotently and pass the
formatter's equivalence check. Nothing here is shipped in a release.

| directory               | source                                                                                                       | commit (2026-12-11) | licence           | what                                                    |
| ----------------------- | ------------------------------------------------------------------------------------------------------------ | ------------------- | ----------------- | ------------------------------------------------------- |
| `nginx/`                | [nginx/nginx](https://github.com/nginx/nginx) `conf/`                                                        | `8da8aff9182886`    | BSD-2-Clause      | the default configs every nginx package ships           |
| `server-configs-nginx/` | [h5bp/server-configs-nginx](https://github.com/h5bp/server-configs-nginx)                                    | `73a91b4b2b7427`    | MIT               | every `.conf` and `mime.types`, in the project's layout |
| `nginx-tests/`          | [nginx/nginx-tests](https://github.com/nginx/nginx-tests)                                                    | `032f56673765ec`    | BSD-2-Clause      | the `nginx.conf` of each test script                    |
| `lua-nginx-module/`     | [openresty/lua-nginx-module](https://github.com/openresty/lua-nginx-module) `t/`                             | `814a5ecce91881`    | BSD-2-Clause      | the config sections of each test script, raw Lua blocks |
| `debian/`               | [nginx-team/nginx](https://salsa.debian.org/nginx-team/nginx) `debian/conf/`                                 | `3db5dd6a3aece6`    | BSD-2-Clause      | Debian's `/etc/nginx/`: `sites-available/`, `snippets/` |
| `ubuntu/`               | [ubuntu/+source/nginx](https://git.launchpad.net/ubuntu/+source/nginx) `debian/conf/`, branch `ubuntu/devel` | `b9a8378210498a`    | BSD-2-Clause      | Ubuntu's `/etc/nginx/`, Debian's with small changes     |
| `fedora/`               | [rpms/nginx](https://src.fedoraproject.org/rpms/nginx)                                                       | `7667585da4c089`    | MIT (unconfirmed) | Fedora's `nginx.conf`                                   |

Each directory holds its source's licence. lua-nginx-module has no licence file, so its `LICENSE`
is the licence section of its `README.markdown`. The `LICENSE` of `debian/` and `ubuntu/` is the
package's `debian/copyright`, which puts `debian/*` under BSD-2-Clause. Fedora's dist-git has no
licence file. Fedora's legal docs make a spec file without a notice MIT, but whether that
covers its `nginx.conf` is not confirmed (A47), and its `LICENSE` says so.

Alpine's packaging (`aports`) is not vendored: aports states no licence for its files.

## How the files were made

`vendor.py` does all of it from fresh clones, and replaces each directory:

```sh
git clone --depth=1 https://github.com/nginx/nginx.git "$clones/nginx"  # and the other three
git clone --depth=1 https://salsa.debian.org/nginx-team/nginx.git "$clones/debian-nginx"
git clone --depth=1 -b ubuntu/devel https://git.launchpad.net/ubuntu/+source/nginx "$clones/ubuntu-nginx"
git clone --depth=1 https://src.fedoraproject.org/rpms/nginx.git "$clones/fedora-nginx"
python3 -I tests/corpus/vendor.py "$clones"
```

- `nginx/` and `server-configs-nginx/` are plain copies.
- `debian/` and `ubuntu/` are plain copies of the package's `debian/conf/`, which the package
  installs as `/etc/nginx/`. `fedora/` is the package's `nginx.conf`: Fedora installs upstream's
  `conf/` for the rest, and its `instance.conf` is a template with placeholders.
- `nginx-tests/`: each test script (`foo.t`) writes its config from a single-quoted Perl heredoc.
  Every such heredoc with `%%TEST_GLOBALS%%` in it becomes `foo.conf` (`foo-2.conf` and so on for
  a second one). The placeholders the test harness fills in get fixed values: the
  `%%TEST_GLOBALS*%%` lines become empty, `%%PORT_8080%%` becomes `8080`, `%%TESTDIR%%`
  becomes `/tmp/nginx-test`, and the two script-specific ones get the script's own value. Nothing
  else changes, so a file is exactly what nginx reads in the test, up to those values.
- `lua-nginx-module/`: each test script's `__DATA__` holds test blocks (`=== TEST 1: ...`) with
  `--- config`, `--- http_config`, `--- main_config`, `--- post_main_config` and
  `--- stream_server_config` sections. Each section becomes part of the script's `.conf` file,
  after a `# TEST n: ... (section)` comment line. Sections that are Perl (`eval`) and blocks marked
  `--- must_die` (nginx is meant to reject them) are left out. The sections sit in different
  contexts in the real test (`config` inside a `server`), which doesn't matter to the parser.

Files are stored byte for byte (`.gitattributes` marks them `-text`). Don't let an editor strip
their trailing whitespace.
