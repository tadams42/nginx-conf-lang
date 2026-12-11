#!/usr/bin/env python3
"""Vendors the corpus from fresh clones of its sources. See README.md in this directory.

    python3 -I tests/corpus/vendor.py CLONES_DIR

CLONES_DIR holds `nginx`, `nginx-tests`, `server-configs-nginx` and `lua-nginx-module`, cloned
from GitHub, and the distribution packaging repositories `debian-nginx`, `ubuntu-nginx` and
`fedora-nginx` (README.md has the URLs). Each source's directory here is replaced, and the commits used are printed for the
README. Files are copied byte for byte, and test configs are extracted without changing a byte
except the placeholders the test harnesses fill in.
"""

import re
import shutil
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent

# nginx-tests' `Test::Nginx::write_file_expand` placeholders, filled the way the harness would,
# with fixed values.
NGINX_TESTS_PLACEHOLDERS = [
    (re.compile(rb"%%TEST_GLOBALS(_HTTP|_STREAM)?%%"), b""),
    (re.compile(rb"%%PORT_(\d+)(_UDP)?%%"), rb"\1"),
    (re.compile(rb"%%TESTDIR%%"), b"/tmp/nginx-test"),
    (re.compile(rb"%%LONG_PATTERN%%"), b"0123456789abcdef" * 17),
    (re.compile(rb"%%RETURN%%"), b"foo"),
]

# lua-nginx-module's Test::Nginx sections that hold nginx configuration. `eval` sections are Perl.
LUA_SECTIONS = re.compile(
    rb"^--- (config|http_config|main_config|post_main_config|stream_server_config)\n", re.MULTILINE
)


def commit(repo: Path) -> str:
    return subprocess.run(
        ["git", "-C", str(repo), "rev-parse", "HEAD"], check=True, capture_output=True, text=True
    ).stdout.strip()


def fresh(name: str) -> Path:
    target = HERE / name
    if target.exists():
        shutil.rmtree(target)
    target.mkdir()
    return target


def nginx_conf(clone: Path) -> None:
    target = fresh("nginx")
    shutil.copy(clone / "LICENSE", target / "LICENSE")
    for path in sorted((clone / "conf").iterdir()):
        shutil.copy(path, target / path.name)


def h5bp(clone: Path) -> None:
    target = fresh("server-configs-nginx")
    shutil.copy(clone / "LICENSE.txt", target / "LICENSE.txt")
    for path in sorted(clone.rglob("*")):
        relative = path.relative_to(clone)
        if not path.is_file() or relative.parts[0] in {".git", ".github"}:
            continue
        if path.name == "mime.types" or path.suffix == ".conf":
            (target / relative).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(path, target / relative)


def debian_conf(clone: Path, name: str) -> None:
    """The `debian/conf/` tree of a Debian-style package (Debian, Ubuntu), installed as
    `/etc/nginx/`. `debian/copyright` puts `debian/*` under BSD-2-Clause."""
    target = fresh(name)
    shutil.copy(clone / "debian" / "copyright", target / "LICENSE")
    conf = clone / "debian" / "conf"
    for path in sorted(conf.rglob("*")):
        if path.is_file():
            relative = path.relative_to(conf)
            (target / relative).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(path, target / relative)


FEDORA_LICENSE = """\
From https://src.fedoraproject.org/rpms/nginx, which has no licence file. Fedora's legal docs
(https://docs.fedoraproject.org/en-US/legal/license-field/) say a spec file without a licence
notice is under the MIT licence, equivalent to MIT No Attribution. Whether that default also
covers other files in dist-git, such as this nginx.conf, is not confirmed (A47).
"""


def fedora(clone: Path) -> None:
    """Fedora's `nginx.conf`. Its other installed configs are upstream's `conf/`, already in
    `nginx/`, and `instance.conf` is a template with `@INSTANCE@` placeholders."""
    target = fresh("fedora")
    (target / "LICENSE").write_text(FEDORA_LICENSE)
    shutil.copy(clone / "nginx.conf", target / "nginx.conf")


def nginx_tests(clone: Path) -> None:
    """Every single-quoted heredoc that is a whole nginx.conf (it has `%%TEST_GLOBALS%%`)."""
    target = fresh("nginx-tests")
    shutil.copy(clone / "LICENSE", target / "LICENSE")
    heredoc = re.compile(rb"<< ?'(\w+)'\)?;?[^\n]*\n(.*?)^\1\n", re.DOTALL | re.MULTILINE)
    for test in sorted(clone.glob("*.t")):
        configs = [
            body for _, body in heredoc.findall(test.read_bytes()) if b"%%TEST_GLOBALS%%" in body
        ]
        for number, body in enumerate(configs, start=1):
            for pattern, value in NGINX_TESTS_PLACEHOLDERS:
                body = pattern.sub(value, body)
            suffix = "" if len(configs) == 1 else f"-{number}"
            (target / f"{test.stem}{suffix}.conf").write_bytes(body)


def lua_nginx_module(clone: Path) -> None:
    """The configuration sections of every test block that nginx is expected to start with, one
    file per test file, each section after a comment that names its test block."""
    target = fresh("lua-nginx-module")
    readme = (clone / "README.markdown").read_text()
    licence = readme[
        readme.index("This module is licensed") : readme.index(
            "[Back to TOC]", readme.index("This module is licensed")
        )
    ]
    (target / "LICENSE").write_text(
        "From README.markdown of https://github.com/openresty/lua-nginx-module\n\n"
        + licence.strip()
        + "\n"
    )
    for test in sorted((clone / "t").glob("*.t")):
        text = test.read_bytes()
        if b"\n__DATA__\n" not in text:
            continue
        data = text.split(b"\n__DATA__\n", 1)[1]
        out = []
        for block in re.split(rb"^(?==== TEST)", data, flags=re.MULTILINE):
            if not block.startswith(b"=== TEST") or b"\n--- must_die" in block:
                continue
            title = block.split(b"\n", 1)[0]
            # A section runs to the next `--- ` line.
            for match in LUA_SECTIONS.finditer(block):
                body = block[match.end() :]
                end = re.search(rb"^--- ", body, re.MULTILINE)
                body = body[: end.start()] if end else body
                if body.strip():
                    out.append(b"# " + title[4:] + b" (" + match.group(1) + b")\n" + body)
        if out:
            (target / f"{test.stem}.conf").write_bytes(b"\n".join(out))


def main() -> None:
    clones = Path(sys.argv[1]).resolve()
    nginx_conf(clones / "nginx")
    h5bp(clones / "server-configs-nginx")
    nginx_tests(clones / "nginx-tests")
    lua_nginx_module(clones / "lua-nginx-module")
    debian_conf(clones / "debian-nginx", "debian")
    debian_conf(clones / "ubuntu-nginx", "ubuntu")
    fedora(clones / "fedora-nginx")
    for name in [
        "nginx",
        "server-configs-nginx",
        "nginx-tests",
        "lua-nginx-module",
        "debian-nginx",
        "ubuntu-nginx",
        "fedora-nginx",
    ]:
        print(f"{name} {commit(clones / name)}")


if __name__ == "__main__":
    main()
