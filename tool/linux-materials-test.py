"""Offline checks for the Linux distribution gate; no builds or store writes."""

import argparse
import base64
import gzip
import hashlib
import io
import json
import os
from pathlib import Path
import re
import runpy
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import unittest

import yaml


tool = Path(__file__).resolve().parent
guix = "guix"
materials = runpy.run_path(tool / "linux-materials.py")
apache = (tool.parent / "app/fonts/Roboto-LICENSE.txt").read_bytes()
supplement = (tool.parent / "cloudflare/notice-supplements/@cloudflare/vite-plugin@2.0.3.txt").read_bytes()
mit = supplement[supplement.index(b"Copyright (c)"):]
text_fonts = ("Roboto-Regular.ttf", "Roboto-Bold.ttf", "DejaVuSans.ttf", "DejaVuSansMono.ttf",
              "DejaVuSansMono-Bold.ttf", "NotoColorEmoji.ttf")
checks = b"checks mesa-cache signed-text safe-vectors general-vectors removal-vectors history roster folder-pages network-governance network-peers network-sync reaction-courier holder-upgrade block-import named-notes sqlcipher member-relay paired upgrade ui-properties bombadil voice voice-apm voice-opus voice-pulse native-stage playback\n"


def add(tar, name, data):
    entry = tarfile.TarInfo(name)
    entry.size = len(data)
    tar.addfile(entry, io.BytesIO(data))


class Materials(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(dir=os.environ["TMPDIR"])
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)

    def test_local_registry_keeps_only_locked_records_without_cache_headers(self):
        path = self.root / "3/x/xyz"
        path.parent.mkdir(parents=True)
        locked = [dict(name="xyz", version=v, checksum=c * 64)
                  for v, c in [("1.0.0", "a"), ("2.0.0", "b")]]
        rows = [dict(name=p["name"], vers=p["version"], cksum=p["checksum"], deps=[])
                for p in locked]
        data = b"\x03\x02\0\0\0etag: local\0"
        for row in [rows[0], dict(rows[0], vers="1.1.0"), rows[1]]:
            data += row["vers"].encode() + b"\0" + json.dumps(row).encode() + b"\0"
        path.write_bytes(data)
        index = materials["cargo_index"](self.root, locked)
        self.assertEqual([json.loads(line) for line in index[Path("3/x/xyz")].splitlines()], rows)
        for bad in (data.replace(b"a" * 64, b"b" * 64), data.replace(b"2.0.0", b"2.1.0"),
                    data.replace(b"xyz", b"abc"), data[:-1]):
            path.write_bytes(bad)
            with self.assertRaises(SystemExit):
                materials["cargo_index"](self.root, locked)

    def test_guix_links_require_the_exact_fixed_sources_and_hash_modes(self):
        fixed = runpy.run_path(tool / "linux-fixed.py")
        expected = {"a": ("file", "a" * 64), "b": ("tree", "b" * 64)}
        archive = dict(format="file", sha256="a" * 64, url="https://example.org/a")
        tree = dict(format="nar-lzip", sha256="c" * 64, url="https://example.org/b")
        fixed["check_links"](expected, dict(a=archive, b=tree))
        for links in (dict(a=archive), dict(a=archive, b=tree, c=tree),
                      dict(a=dict(archive, sha256="d" * 64), b=tree),
                      dict(a=archive, b=dict(tree, format="file", sha256="b" * 64)),
                      dict(a=archive, b=dict(tree, url=archive["url"])),
                      dict(a=archive, b=dict(tree, url="http://example.org/b"))):
            with self.subTest(links=links), self.assertRaises(ValueError):
                fixed["check_links"](expected, links)
        duplicate = self.root / "links.json"
        duplicate.write_text('{"a": 1, "a": 2}')
        with self.assertRaisesRegex(ValueError, "Duplicate"):
            fixed["read"](duplicate)
        with self.assertRaisesRegex(SystemExit, "Private font"):
            fixed["check_links"](expected, dict(a=archive, b=dict(tree, url="https://example.org/MB%20Type")))
        with self.assertRaisesRegex(ValueError, "Private font digest"):
            script = self.root / "linux-fixed.py"
            shutil.copy(tool / script.name, script)
            shutil.copy(tool / "linux-notices.py", self.root)
            (self.root / "private-fonts.sha256").write_text("c" * 64 + "  fixture.otf\n")
            runpy.run_path(script)["check_links"](expected, dict(a=archive, b=tree))

    def test_guix_recipe_copies_bind_bootstrap_exclusions(self):
        # Real Guix text paths for two synthetic recipes. Neither is
        # installed: the parser must resolve the dependency from this kit.
        output = "/gnu/store/" + "a" * 32 + "-app"
        app = "/gnu/store/2svcpff5vb0398f8vfjr9y4njzcis42r-app.drv"
        builder = "/gnu/store/vzk7pghjp04rfaxcglp5if4qg4pys8fj-builder"
        source = "/gnu/store/2y3lsn51wljnz9242zmhbx77nlza37yv-example"
        drv = "/gnu/store/hlyxg9xaj2nrai8p455jb4p3g33x6arr-example.drv"
        digest = hashlib.sha256(b"test").hexdigest()
        (self.root / Path(app).name).write_text(
            f'Derive([("out","{output}","","")],[("{drv}",["out"])],["{builder}"],"x86_64-linux","builder",[],[])')
        directory = self.root / Path(builder).name
        materials["write"](directory / "script", b"builder")
        recipe = self.root / Path(drv).name
        recipe.write_text(f'Derive([("out","{source}","sha256","{digest}")],[],[],"x86_64-linux",'
                          '"builtin:download",[],[("url","https://example.org/file")])')
        plan = self.root / "guix.json"
        inventory = dict(root={output: app}, input=[app, drv, builder], fixed={drv: source}, bootstrap={})
        materials["save"](plan, inventory)
        sources = runpy.run_path(tool / "linux-fixed.py")["sources"]
        self.assertEqual(sources(plan, self.root, guix), {source: ("file", digest)})
        for name, message in [("font-mb-type", "Private font"), ("font-other-1", "Unexpected Linux font")]:
            materials["save"](plan, dict(inventory, root={output.replace("-app", "-" + name): app}))
            with self.assertRaisesRegex(SystemExit, message):
                sources(plan, self.root, guix)

        def reject(inventory, reason):
            materials["save"](plan, inventory)
            result = subprocess.run([guix, "repl", "-q", "--", tool / "linux-fixed.scm", plan, self.root],
                                    capture_output=True, text=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(reason, result.stderr)

        (directory / "extra").write_bytes(b"unlisted")
        reject(inventory, "Guix recipe directory differs from store path")
        shutil.rmtree(directory)
        reject(inventory, "Missing Guix recipe input")
        reject(dict(inventory, input=[app, drv]), "Guix recipe inventory differs")
        recipe.write_text(recipe.read_text().replace("/file", "/guix/bootstrap/file"))
        reject(dict(inventory, fixed={}, bootstrap={drv: source}), "Recipe does not reproduce its store path")

    def test_flutter_sources_follow_nested_pins_not_repository_names(self):
        def git(*args):
            return materials["run"]("git", "-C", self.root, "-c", "user.name=Test", "-c",
                                    "user.email=test@example.org", *args)

        git("init", "-q")
        url = "https://flutter.googlesource.com/example"
        git("commit", "--allow-empty", "--no-gpg-sign", "-qm", "child")
        child = git("rev-parse", "HEAD")
        child_tree = git("rev-parse", "HEAD^{tree}")
        nested = self.root / "DEPS"
        nested.write_text(f"vars = {{}}\ndeps = {{'nested': '{url}@{child}'}}\n")
        git("add", "DEPS")
        git("update-index", "--add", "--cacheinfo", f"160000,{child},nested")
        git("commit", "--no-gpg-sign", "-qm", "parent")
        parent = git("rev-parse", "HEAD")

        def index(commit):
            return materials["flutter_index"]([("parent", url, commit, True)],
                                              lambda path, repo, rev: self.root)

        self.assertEqual(index(parent), {
            "parent": dict(url=url, commit=parent, tree=git("rev-parse", "HEAD^{tree}")),
            "parent/nested": dict(url=url, commit=child, tree=child_tree),
        })
        nested.write_text(nested.read_text().replace(child, parent))
        git("commit", "--no-gpg-sign", "-qam", "inconsistent nested pin")
        with self.assertRaisesRegex(SystemExit, "Gitlinks differ"):
            index(git("rev-parse", "HEAD"))

    def test_restored_tree_checks_modes_links_and_raw_line_endings(self):
        check = runpy.run_path(tool / "linux-upstream.py")["check_tree"]
        tree = self.root / "tree"
        tree.mkdir()
        script = tree / "script"
        script.write_bytes(b"hello\r\n")
        script.chmod(0o755)
        link = tree / "link"
        link.symlink_to("script")

        def git(*args):
            return subprocess.check_output(["git", *args], cwd=tree, text=True).strip()

        git("init", "-q", "--template=")
        git("-c", "core.autocrlf=false", "add", ".")
        expected = git("write-tree")
        shutil.rmtree(tree / ".git")
        check(tree, expected, self.root)
        for change in ("mode", "line endings", "target"):
            with self.subTest(change=change):
                if change == "mode":
                    script.chmod(0o644)
                elif change == "line endings":
                    script.chmod(0o755)
                    script.write_bytes(b"hello\n")
                else:
                    script.write_bytes(b"hello\r\n")
                    link.unlink()
                    link.symlink_to("other")
                with tempfile.TemporaryDirectory(dir=self.root) as work:
                    with self.assertRaisesRegex(ValueError, "pinned Git tree"):
                        check(tree, expected, Path(work))

    def test_linked_preview_checks_external_notice_inventory_and_archived_bytes(self):
        links = runpy.run_path(tool / "linux-links.py")
        root = self.root / "preview"
        reviewed = self.root / "reviewed"
        notice = root / "notices/supplements/component/LICENSE"
        materials["write"](notice, b"Original credit")
        materials["write"](root / "PATENTS", b"Patent terms")
        materials["write"](reviewed / "notices.sha256", materials["inventory"](root))
        materials["save"](root / "guix.json", {"input": ["/gnu/store/example.drv"]})
        for name in ("flutter/deps.json", "flutter/sdk.patch", "flutter/tools.lock",
                     "guix-links.json", "lalia.tar.gz", "library-links.html", "registry-links.json",
                     "upstream.json", "recipes/example.drv",
                     "cargo/index/3/a/abc"):
            materials["write"](root / name, b"fixture")
        shutil.copyfile(tool.parent / "doc/linux-materials.md", root / "BUILD.md")

        def check():
            (root / "SHA256SUMS").write_bytes(materials["inventory"](root))
            return links["check_inventory"](root, reviewed)

        files = check()
        output = self.root / "linux-preview.tar.gz"
        links["archive"](root, files, output)
        with tarfile.open(output) as tar:
            self.assertEqual(tar.extractfile("materials/notices/supplements/component/LICENSE").read(),
                             b"Original credit")
        output.unlink()
        extra = root / "extra"
        extra.write_bytes(b"unrelated")
        with self.assertRaisesRegex(SystemExit, "Unexpected file"):
            check()
        extra.unlink()
        extra = root / "recipes/renamed.tar"
        extra.write_bytes(b"unlisted")
        with self.assertRaisesRegex(SystemExit, "Guix recipe set differs from plan"):
            check()
        extra.unlink()
        notice.write_bytes(b"Changed credit")
        with self.assertRaisesRegex(SystemExit, "changed preview member"):
            links["archive"](root, files, output)
        self.assertFalse(output.exists())
        with self.assertRaisesRegex(SystemExit, "reviewed notices"):
            check()

    def test_private_downloads_bind_the_pack_and_companion(self):
        rehearse = runpy.run_path(tool / "linux-links.py")["rehearse"]
        root = self.root / "preview"
        pack = self.root / "builder-only-name.tar.gz"
        pack.write_bytes(b"Original pack")
        revision = "a" * 40
        credits = f"Lalia Linux {revision}\n{materials['sha256'](pack)}  {pack.name}\n"
        materials["write"](root / "notices/THIRD-PARTY.txt", credits.encode())
        (root / "lalia.tar.gz").write_bytes(b"Source")
        (root / "library-links.html").write_bytes(b'<a href="lalia.tar.gz">Source</a>')
        files = {str(p.relative_to(root)): materials["sha256"](p) for p in root.rglob("*") if p.is_file()}
        output = self.root / "local"
        rehearse(root, files, pack, output)
        page = (output / "index.html").read_text()
        self.assertIn(revision, page)
        self.assertNotIn(pack.name, page)
        self.assertNotIn(str(self.root), page)
        names = ("pack.tar.gz", "linux-preview.tar.gz", "lalia.tar.gz", "library-links.html")
        self.assertCountEqual(re.findall('href="([^"]+)"', page), names)
        for name in names:
            line, = [line for line in page.splitlines() if f'href="{name}"' in line]
            self.assertIn(materials["sha256"](output / name), line)
        with tarfile.open(output / "linux-preview.tar.gz") as tar:
            for name in ("lalia.tar.gz", "library-links.html"):
                self.assertEqual(tar.extractfile("materials/" + name).read(), (output / name).read_bytes())
        with self.assertRaises(FileExistsError):
            rehearse(root, files, pack, output)
        pack.write_bytes(b"Different binary")
        other = self.root / "other"
        with self.assertRaisesRegex(SystemExit, "Changed rehearsal file: pack"):
            rehearse(root, files, pack, other)
        self.assertFalse(other.exists())

    def test_source_page_preserves_distinct_git_pins_and_download_hashes(self):
        render = runpy.run_path(tool / "linux-links.py")["page"]
        url = "https://example.org/repo"
        git = {"first": dict(url=url, commit="a" * 40, tree="b" * 40),
               "second": dict(url=url, commit="c" * 40, tree="d" * 40)}
        files = {"npm/pkg.tgz": dict(url="https://example.org/pkg?a=1&b=2", package="pkg@1", sha512="e" * 128)}
        guix = {"/gnu/store/source": dict(url="https://example.org/source", format="nar-zstd", sha256="f" * 64)}
        page = render("1" * 40, "2" * 64, {}, git, files, guix).decode()
        self.assertIn('href="lalia.tar.gz"', page)
        for path, pin in git.items():
            self.assertIn(f'href="{url}">{path}</a><br><code>Git commit {pin["commit"]} · tree {pin["tree"]}', page)
        self.assertIn('href="https://example.org/pkg?a=1&amp;b=2">pkg@1</a><br><code>SHA-512 ' + "e" * 128, page)
        self.assertIn("SHA-256 " + "f" * 64 + " · nar-zstd", page)
        with self.assertRaisesRegex(ValueError, "Invalid source URL"):
            render("1" * 40, "2" * 64, {}, {}, {}, {"bad": dict(url="http://example.org/source")})

    def test_preview_unifies_tool_and_app_archives_only_when_hashes_agree(self):
        registry = materials["registry_links"]
        app = json.loads(registry(set(), {}))
        packages = yaml.safe_load((tool.parent / "app/pubspec.lock").read_bytes())["packages"]
        shared = next(name for name, package in packages.items() if package["source"] == "hosted")
        extra = dict(description=dict(url="https://pub.dev", name="tool_only", sha256="e" * 64),
                     source="hosted", version="1.0.0")

        def preview():
            lock = dict(packages={shared: packages[shared], "tool_only": extra})
            return json.loads(registry(set(), {}, tools=yaml.safe_dump(lock).encode()))

        links = preview()
        added = links.pop("pub/tool_only-1.0.0.tar.gz")
        self.assertEqual(links, app)
        self.assertIn("not shipped", added["package"])
        self.assertEqual(added["url"], "https://pub.dev/api/archives/tool_only-1.0.0.tar.gz")
        packages[shared]["description"]["sha256"] = "0" * 64
        with self.assertRaisesRegex(SystemExit, "Conflicting pub source"):
            preview()
        materials["write"](self.root / "flutter/tools.lock", b"unreviewed")
        with self.assertRaisesRegex(SystemExit, "Flutter tool lock"):
            runpy.run_path(tool / "linux-links.py")["check_tools"](self.root, self.root)

    def test_restored_pub_requires_the_locked_version_in_the_recipient_cache(self):
        check = materials["check_pub_config"]
        cache = self.root / "fresh cache"
        lock = b"packages:\n  sample: {source: hosted, version: 1.0.0+4}\n  flutter: {source: sdk}\n"
        (self.root / "pubspec.lock").write_bytes(lock)
        config = self.root / ".dart_tool/package_config.json"
        config.parent.mkdir()
        expected = cache / "hosted/pub.dev/sample-1.0.0+4"
        for path in (None, self.root / "other" / expected.name, expected.with_name("sample-2.0.0")):
            packages = [] if path is None else [dict(name="sample", rootUri=path.as_uri())]
            config.write_text(json.dumps(dict(packages=packages)))
            with self.assertRaisesRegex(SystemExit, "package: sample"):
                check(self.root, cache, lock)
        uri = expected.as_uri().replace("%2B", "+")
        config.write_text(json.dumps(dict(packages=[dict(name="sample", rootUri=uri)])))
        check(self.root, cache, lock)
        with self.assertRaisesRegex(SystemExit, "lock changed"):
            check(self.root, cache, lock.replace(b"1.0.0", b"2.0.0"))

    def test_data_and_documentation_are_not_covered_by_pub_code_licenses(self):
        pins = runpy.run_path(tool / "linux-notices.py")
        registry = json.loads(materials["registry_links"](set(), {}))
        notices = {}
        for key, spec in pins["PUB"].items():
            path = f"notices/{key}"
            notices[f"{path}/ATTRIBUTION.txt"] = hashlib.sha256(spec.credit.encode()).hexdigest()
            notices.update({f"{path}/{name}": digest for name, digest in spec.members.items()})
            target = self.root / path
            materials["write"](target / "LICENSE", mit)
            materials["write"](target / "ATTRIBUTION.txt", spec.credit.encode())
            self.assertIn("separate data", materials["assess"](target, "pub", "")[1])
        check = pins["check_pub_notices"]
        check(notices, registry)
        for name in notices:
            with self.subTest(name=name), self.assertRaisesRegex(SystemExit, "wrong pub notice"):
                check({**notices, name: "0" * 64}, registry)
        page = runpy.run_path(tool / "linux-links.py")["page"]("a" * 40, "b" * 64, {}, {}, registry, {})
        for text in ("Mozilla Contributors", "Korean Wikipedia contributors", "English Wiktionary contributors"):
            self.assertIn(text.encode(), page)

    def test_restore_rejects_unrelated_target_before_creating_cache(self):
        destination = self.root / "deps"
        result = subprocess.run([sys.executable, tool / "linux-restore.py", self.root, destination],
                                env=dict(os.environ, CARGO_BUILD_TARGET="aarch64-apple-darwin"),
                                text=True, capture_output=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("GNU/Linux only", result.stderr)
        self.assertFalse(destination.exists())

    def test_linked_restore_stops_before_activation_on_bad_download(self):
        (self.root / "cargo/index").mkdir(parents=True)
        destination = self.root / "deps"
        # The URL policy rejects plain HTTP before opening a socket.
        materials["save"](self.root / "registry-links.json", {
            "cargo/test-1.crate": dict(url="http://static.crates.io/crates/test/test-1.crate", sha256="a" * 64),
        })
        result = subprocess.run([sys.executable, tool / "linux-restore.py", "--download", self.root, destination],
                                text=True, capture_output=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Failed to restore cargo/test-1.crate", result.stderr)
        attempt = json.loads(result.stdout)
        self.assertIsNone(attempt["httpStatus"])
        self.assertEqual(attempt["size"], 0)
        self.assertEqual(attempt["actual"], hashlib.sha256(b"").hexdigest())
        self.assertFalse(destination.exists())

    def test_restore_activates_both_caches_together(self):
        destination = self.root / "private caches"
        (self.root / "cargo/index").mkdir(parents=True)
        (self.root / "cargo/test-1.crate").write_bytes(b"crate")
        (self.root / "pub").mkdir()
        archive = self.root / "pub/test-1.tar.gz"
        archive.write_bytes(b"invalid archive")
        command = [sys.executable, tool / "linux-restore.py", self.root, destination]
        failure = subprocess.run(command, text=True, capture_output=True)
        self.assertNotEqual(failure.returncode, 0)
        self.assertIn("ReadError", failure.stderr)
        self.assertFalse(destination.exists())

        with tarfile.open(archive, "w:gz") as tar:
            add(tar, "lib/test.dart", b"test package")
        subprocess.run(command, check=True)
        config = tomllib.loads((destination / "cargo/config.toml").read_text())
        self.assertEqual(config["source"]["linux-sources"]["local-registry"], str(self.root / "cargo"))
        package = destination / "pub/hosted/pub.dev/test-1/lib/test.dart"
        self.assertEqual(package.read_bytes(), b"test package")
        failure = subprocess.run(command, text=True, capture_output=True)
        self.assertNotEqual(failure.returncode, 0)
        self.assertIn("new destination", failure.stderr)
        self.assertEqual(package.read_bytes(), b"test package")

    def test_cargo_sources_cover_both_linux_targets_and_optional_dependencies(self):
        cargo = self.root / "cargo"
        cargo.write_text(f"""#!{sys.executable}
import json, sys
args = sys.argv[1:]
assert args[0] == "metadata" and "--frozen" in args
target = args[args.index("--filter-platform") + 1] if "--filter-platform" in args else "all"
names = ["common", {{"x86_64-unknown-linux-gnu": "x86", "aarch64-unknown-linux-gnu": "arm"}}.get(target, "apple")]
if "--all-features" in args:
    names.append("optional")
print(json.dumps(dict(resolve=names, packages=[dict(name=n, version="1", source={materials['CRATES_IO']!r})
                                              for n in names])))
""")
        cargo.chmod(0o700)
        _, archives = materials["cargo_graphs"](dict(os.environ, PATH=str(self.root)))
        self.assertEqual(archives, {"common-1.crate", "optional-1.crate", "x86-1.crate", "arm-1.crate"})
        locked = tomllib.loads((tool.parent / "Cargo.lock").read_text())["package"]
        selected = {f"{p['name']}-{p['version']}.crate" for p in locked if p["name"] in ("iroh", "automerge")}
        self.assertTrue(selected)
        self.assertEqual({file for kind, file, *_ in materials["registry"](selected) if kind == "cargo"},
                         selected)

    def test_notice_text_and_expression(self):
        for name, declaration, text, expected in [
            ("LICENSE", "Apache-2.0", apache, True),
            ("LICENSE", "Unknown", apache, False),
            ("LICENSE", "MIT AND Apache-2.0", apache, False),
            ("LICENSE", "MIT OR Apache-2.0", apache, True),
            ("LICENSE", "(MIT OR Apache-2.0) AND ISC", apache, False),
            ("LICENSE", "MIT OR ISC", apache, False),
            ("LICENSE", "MPL-2.0 OR Apache-2.0", apache, False),
            ("LICENSE", "MIT", apache, False),
            ("LICENSE", "Apache-2.0", apache + b"Additional restrictions", False),
            ("LICENSE", "Apache-2.0", b"", False),
            ("license.rs", "Apache-2.0", apache, False),
            ("NOTICE", "Apache-2.0", apache, False),
        ]:
            with self.subTest(name=name, declaration=declaration, size=len(text)):
                archive = self.root / "example-1.crate"
                with tarfile.open(archive, "w") as tar:
                    add(tar, "example-1/Cargo.toml", (
                        f'[package]\nname="example"\nversion="1"\nlicense="{declaration}"').encode())
                    add(tar, f"example-1/{name}", text)
                with tempfile.TemporaryDirectory(dir=self.root) as target:
                    terms = materials["registry_notices"](archive, "cargo", Path(target), self.root)
                    details, issue = materials["assess"](Path(target), "cargo", terms)
                    self.assertEqual(issue is None, expected, details)

    def test_channel_license_does_not_cover_embedded_queue(self):
        archive = self.root / "futures-channel-1.crate"
        for headers, error in [([], "Missing or ambiguous"), ([b"/* changed */\n"], "changed BSD"),
                               ([b"one", b"two"], "Missing or ambiguous")]:
            with self.subTest(headers=headers):
                with tarfile.open(archive, "w") as tar:
                    add(tar, archive.stem + "/Cargo.toml",
                        b'[package]\nname="futures-channel"\nversion="1"\nlicense="MIT"')
                    add(tar, archive.stem + "/LICENSE", mit)
                    for header in headers:
                        add(tar, archive.stem + "/src/mpsc/queue.rs", header)
                with self.assertRaisesRegex(SystemExit, error):
                    materials["registry_notices"](archive, "cargo", self.root / "notices", self.root)

    def test_adaptations_require_review_even_with_a_recognized_package_license(self):
        pins = runpy.run_path(tool / "linux-notices.py")
        lock = tomllib.loads((tool.parent / "Cargo.lock").read_text())
        archives = {f"cargo/{p['name']}-{p['version']}.crate": p["checksum"]
                    for p in lock["package"] if "source" in p}
        for key, credit in (("cargo/tower-0.5.3.crate", "Copyright 2017, Twitter Inc."),
                            ("cargo/sha2-0.11.3.crate", "Copyright The Mbed TLS Contributors"),
                            ("cargo/zlib-rs-0.6.9.crate", "Copyright (c) 2023 Tokio Contributors")):
            target = self.root / key
            materials["write"](target / "LICENSE", mit)
            with self.assertRaisesRegex(SystemExit, "changed Cargo source"):
                materials["adaptation_notices"](target, key, "0" * 64, pins)
            materials["adaptation_notices"](target, key, archives[key], pins)
            self.assertIn(credit, (target / "ATTRIBUTION.txt").read_text())
            self.assertEqual((target / "adaptations/LICENSE-APACHE").read_bytes(), apache)
            self.assertEqual((target / "LICENSE").read_bytes(), mit)
            self.assertIn("adapted components", materials["assess"](target, "cargo", "MIT")[1])

    def test_driver_feature_changes_invalidate_source_only_credits(self):
        check = materials["check_adaptation_features"]
        tree = "tower v0.5.3|timeout,util\n\nzlib-rs v0.6.9|rust-allocator"
        check("x86_64", tree)
        for extra in ("tower v0.5.3|load,util", "zlib-rs v0.6.9|std (*)", "zlib-rs v0.6.9|avx512"):
            with self.subTest(extra=extra), self.assertRaisesRegex(SystemExit, "features"):
                check("x86_64", tree + "\n" + extra)

    def test_crate_supplements_require_review(self):
        lock = tomllib.loads((tool.parent / "Cargo.lock").read_text())
        digest, = [p["checksum"] for p in lock["package"]
                   if p["name"] == "genawaiter" and p["version"] == "0.99.1"]
        author = "John Simon <john@whatisaph.one>"
        info = dict(authors=[author], license="MIT")
        target = self.root / "notices"
        for change in [dict(authors=[]), dict(authors=["Someone else"]), dict(license="Apache-2.0")]:
            with self.subTest(change=change), self.assertRaisesRegex(SystemExit, "supplement differs"):
                materials["crate_supplement"](target, "genawaiter-0.99.1", digest, dict(info, **change))

        # Matching metadata in a repacked crate does not authorize the supplement.
        archive = self.root / "genawaiter-0.99.1.crate"
        with tarfile.open(archive, "w") as tar:
            add(tar, archive.stem + "/Cargo.toml", (
                f'[package]\nname="genawaiter"\nversion="0.99.1"\nauthors=["{author}"]\nlicense="MIT"'
            ).encode())
        with self.assertRaisesRegex(SystemExit, "supplement differs"):
            materials["registry_notices"](archive, "cargo", target, self.root)

        materials["crate_supplement"](target, "genawaiter-0.99.1", digest, info)
        origin = (target / "origin.txt").read_text()
        for credit in (digest, author, "Cargo.toml package.authors", 'package.license = "MIT"', "Lalia"):
            self.assertIn(credit, origin)
        self.assertNotIn("copyright", origin.lower())
        self.assertEqual(materials["identify"](target / "LICENSE.supplement"), "MIT")
        details, issue = materials["assess"](target, "cargo", "MIT")
        self.assertIn("Lalia", details)
        self.assertIn("attribution", issue)

        # Choosing a recognized alternative must not bypass supplement review.
        for crate, digest in materials["MISSING_TERMS"].items():
            self.assertIn(digest, [p.get("checksum") for p in lock["package"]
                                   if f"{p['name']}-{p['version']}" == crate])
        for crate, declaration in [("binary-merge-0.1.2", "MIT OR Apache-2.0"),
                                   ("genawaiter-macro-0.99.1", "MIT/Apache-2.0")]:
            materials["crate_supplement"](target, crate, materials["MISSING_TERMS"][crate],
                                          dict(authors=["Author"], license=declaration))
            self.assertEqual(materials["identify"](target / "LICENSE.supplement"), "MIT")
            self.assertEqual((target / "LICENSE-APACHE").read_bytes(), apache)
            origin = (target / "origin.txt").read_text()
            self.assertIn("standard MIT text", origin)
            self.assertIn("Apache-2.0 alternative", origin)
            details, issue = materials["assess"](target, "cargo", declaration)
            self.assertIn("using MIT", details)
            self.assertIn("attribution", issue)

    def test_inferred_pub_and_incompatible_guix(self):
        (self.root / "LICENSE").write_bytes(apache)
        for missing in [None, "", {"type": "Apache-2.0"}]:
            _, issue = materials["assess"](self.root, "npm", missing)
            self.assertIsNotNone(issue)
        details, issue = materials["assess"](self.root, "pub", "")
        self.assertIsNone(issue)
        self.assertIn("Apache-2.0", details)
        terms = materials["guix_id"]("GPL 2")
        details, issue = materials["assess"](self.root, "guix", terms)
        self.assertIn("GPL-2.0-only", details)
        self.assertIsNotNone(issue)

    def test_rust_notices_follow_the_library_not_just_the_closure(self):
        scripts = self.root / "tool"
        pins = scripts / "notice-supplements/guix"
        library = pins / "library-1"
        library.mkdir(parents=True)
        for name in ("linux-materials.py", "linux-notices.py"):
            shutil.copy(tool / name, scripts)
        plan = runpy.run_path(scripts / "linux-materials.py")["guix_plan"]
        output = "/gnu/store/" + "a" * 32 + "-library-1"
        archive = "/gnu/store/" + "b" * 32 + "-rust-example-1.tar.gz"
        digest = "c" * 64
        repack = "rust-example-1.tar.zst"
        package = dict(fixedOutput=archive, crateSHA256=digest, repack=repack)
        body = library / "RUST-NOTICES.txt"
        body.write_bytes(b"Original terms")
        index = library / "RUST-SOURCES.json"
        index.write_text(json.dumps(dict(component=library.name, packages=[package],
                                         noticeSHA256=materials["sha256"](body))))
        (pins / "library-1.sha256").write_text(
            f"Library: review\n{digest}  {'d' * 32}-library-1.tar.gz\n{digest}  LICENSE\n\nsupplied\n"
            f"{materials['sha256'](body)}  {body.name}\n{materials['sha256'](index)}  {index.name}\n")
        inventory = f"root\t{output}\tlibrary.drv\nfixed\toriginal.drv\t{archive}\n"
        row = f"crate\tlibrary-1\t{archive}\t{digest}\t{repack}\n"
        guix = self.root / "guix"

        def collect(crates):
            guix.write_text(f"#!/bin/sh\ncat <<'EOF'\n{inventory}{crates}EOF\n")
            guix.chmod(0o755)
            return plan({Path(output)}, guix)

        self.assertEqual(collect(row)["fixed"]["original.drv"], archive)
        for change in ("", row.replace(digest, "e" * 64), row.replace(repack, "-"),
                       row.replace("library-1", "elsewhere-1"), row + row):
            with self.subTest(change=change), self.assertRaisesRegex(SystemExit, "Rust input"):
                collect(change)

    def test_fixed_notices_are_pinned_reviewed_and_placed(self):
        store = self.root / "store"
        out = self.root / "materials"
        item = store / ("a" * 32 + "-dav1d-1.5.3")
        name = "guix/" + item.name
        target = out / "notices" / name
        # Use an automatically recognized copyright license. The patent
        # terms must still require review, even with no other finding.
        materials["write"](item / "share/doc/dav1d/COPYING", mit)
        checkout = store / ("b" * 32 + "-dav1d-1.5.3-checkout")
        source = checkout / "doc/PATENTS"
        other = store / "other-libaom-checkout"
        materials["write"](other / "PATENTS", b"libaom terms")
        plan = dict(input=[], root={str(item): "dav1d.drv"}, licenses={str(item): ["Expat"]},
                    fixed={"dav1d-checkout.drv": str(checkout), "libaom.drv": str(other)})
        # Pin this miniature source in the fixture checkout.
        text = b"dav1d terms\n"
        member = str(source.relative_to(store))
        pin = f"{hashlib.sha256(text).hexdigest()}  {member}\n".encode()
        materials["write"](self.root / "tool/notice-supplements/dav1d.sha256", pin)
        pulse = store / ("e" * 32 + "-pulseaudio-17.0")
        archive = store / ("f" * 32 + "-pulseaudio-17.0.tar.xz")
        with tarfile.open(archive, "w:xz") as tar:
            add(tar, "pulseaudio-17.0/LGPL", b"Full license")
            add(tar, "pulseaudio-17.0/src/example.c", b"Attribution\ncode")
        pulse_pin = ("PulseAudio: review libpulse\n"
                     f"{materials['sha256'](archive)}  {archive.name}\n"
                     f"{hashlib.sha256(b'Full license').hexdigest()}  pulseaudio-17.0/LGPL\n"
                     f"{hashlib.sha256(b'Attribution').hexdigest()}  pulseaudio-17.0/src/example.c  11\n")
        pins = self.root / "tool/notice-supplements/guix/pulseaudio-17.0.sha256"
        pins.parent.mkdir()
        pins.write_text(pulse_pin)
        materials["write"](pulse / "share/doc/pulseaudio/LICENSE", b"Summary")
        plan["fixed"]["pulse-source.drv"] = str(archive)
        plan["root"][str(pulse)] = "pulse.drv"
        plan["licenses"][str(pulse)] = ["LGPL 2.1+"]
        library = store / ("g" * 32 + "-library.so")
        code = store / ("h" * 32 + "-library-checkout") / "src/example.c"
        materials["write"](code, b"header\nterms\ncode\ncredit\n")
        extra = pins.parent / "library.so/credits.txt"
        materials["write"](extra, b"Generated data credit")
        checkout_pin = ("Library: review component terms\n"
                        f"checkout  {code.parent.parent.name}\n"
                        f"{hashlib.sha256(b'termscredit').hexdigest()}  src/example.c  7:12,18:24  "
                        f"{materials['sha256'](code)}\n\nsupplied\n"
                        f"{materials['sha256'](extra)}  credits.txt\n")
        (pins.parent / "library.so.sha256").write_text(checkout_pin)
        plan["fixed"]["library-source.drv"] = str(code.parent.parent)
        plan["root"][str(library)] = "library.drv"
        plan["licenses"][str(library)] = []
        items = {item, pulse, library}
        script = self.root / "tool/linux-materials.py"
        shutil.copy(tool / script.name, script)
        shutil.copy(tool / "linux-notices.py", script.parent)
        collect = runpy.run_path(script)["guix_reviews"]
        with self.assertRaisesRegex(SystemExit, "fixed dav1d"):
            collect(dict(plan, fixed={"libaom.drv": str(other)}), items, None, out, [], {})
        materials["write"](source, text + b"changed")
        with self.assertRaisesRegex(SystemExit, "Wrong dav1d"):
            collect(plan, items, None, out, [], {})
        source.unlink()
        with self.assertRaisesRegex(SystemExit, "Missing or linked"):
            collect(plan, items, None, out, [], {})
        source.write_bytes(text)
        for suffix in ("cups-2.4.14", "cups-minimal-2.4.14", "libcups-3.0"):
            with self.subTest(output=suffix), self.assertRaisesRegex(SystemExit, "Unexpected CUPS"):
                collect(plan, items | {store / ("c" * 32 + "-" + suffix)}, None, out, [], {})
        pins.write_text(pulse_pin.replace("  11\n", "  12\n"))
        with self.assertRaisesRegex(SystemExit, "Wrong PulseAudio notice"):
            collect(plan, items, None, out, [], {})
        pins.write_text(pulse_pin)
        original = code.read_bytes()
        code.write_bytes(original + b"changed")
        with self.assertRaisesRegex(SystemExit, "Wrong or linked Library source"):
            collect(plan, items, None, out, [], {})
        code.write_bytes(original)
        library_pin = pins.parent / "library.so.sha256"
        library_pin.write_text(checkout_pin.replace("7:12,18:24", "7:12"))
        with self.assertRaisesRegex(SystemExit, "Wrong Library notice"):
            collect(plan, items, None, out, [], {})
        library_pin.write_text(checkout_pin.replace("7:12,18:24", "7:19,18:24"))
        with self.assertRaisesRegex(SystemExit, "Invalid notice range"):
            collect(plan, items, None, out, [], {})
        library_pin.write_text(checkout_pin)
        extra.write_bytes(b"Wrong credit")
        with self.assertRaisesRegex(SystemExit, "Wrong supplied notice"):
            collect(plan, items, None, out, [], {})
        extra.write_bytes(b"Generated data credit")
        summary, reviews = [], {}
        collect(plan, items, None, out, summary, reviews)
        pulse_key = "guix/" + pulse.name
        upstream = out / "notices" / pulse_key / "upstream/pulseaudio-17.0"
        self.assertEqual((upstream / "LICENSE.LGPL.txt").read_bytes(), b"Full license")
        self.assertEqual((upstream / "src/LICENSE.example.c.txt").read_bytes(), b"Attribution")
        self.assertIn("review libpulse", reviews[pulse_key]["issue"])
        self.assertEqual((out / "notices/guix" / library.name / "upstream/src/LICENSE.example.c.txt").read_bytes(),
                         b"termscredit")
        self.assertEqual((out / "notices/guix" / library.name / "supplement/credits.txt").read_bytes(),
                         extra.read_bytes())
        self.assertIn("AOM Patent License 1.0", summary[0])
        self.assertEqual((target / "PATENTS").read_bytes(), text)
        self.assertEqual((target / "PATENTS.sha256").read_bytes(), pin)
        self.assertEqual((out / "PATENTS").read_bytes(), text)
        self.assertFalse((checkout / "PATENTS").exists())
        self.assertEqual(reviews[name]["resolution"], "")
        with self.assertRaisesRegex(SystemExit, "unresolved"):
            materials["check_reviews"](out / "notices", reviews, None)
        materials["store_archive"](plan, out, store)
        with tarfile.open(out / "store.tar") as tar:
            self.assertEqual({f.name: tar.extractfile(f).read() for f in tar if f.isfile()},
                             {"PATENTS": text, member: text, other.name + "/PATENTS": b"libaom terms",
                               archive.name: archive.read_bytes(),
                               str(code.relative_to(store)): original})

    def test_one_word_change_to_mit_requires_review(self):
        license = self.root / "LICENSE"
        license.write_bytes(mit)
        self.assertIsNone(materials["assess"](self.root, "npm", "MIT")[1])
        license.write_bytes(mit.replace(b"without restriction", b"with restriction"))
        details, issue = materials["assess"](self.root, "npm", "MIT")
        self.assertIn("unrecognized", details)
        self.assertIsNotNone(issue)

    def test_review_is_explicit_and_bound_to_evidence(self):
        package = self.root / "package"
        package.mkdir()
        report = self.root / "report"

        def check(review=None):
            entry = materials["review_entry"](package, "source", "unknown", "verify license")
            materials["check_reviews"](report, {"example": entry}, review)

        with self.assertRaisesRegex(SystemExit, "unresolved"):
            check()
        reviews = self.root / "reviews"
        shutil.copytree(report, reviews)
        with self.assertRaisesRegex(SystemExit, "unresolved"):
            check(reviews)
        path = reviews / "REVIEW.json"
        decisions = json.loads(path.read_text())
        decisions["example"]["resolution"] = "Generated index; no additional code."
        path.write_text(json.dumps(decisions))
        materials["write"](reviews / "supplements/example/NOTICE", b"Attribution")
        check(reviews)
        self.assertEqual((report / "supplements/example/NOTICE").read_bytes(), b"Attribution")
        (package / "LICENSE").write_text("Different terms")
        with self.assertRaisesRegex(SystemExit, "unresolved"):
            check(reviews)

    def test_npm_cache_is_checked_against_the_lock(self):
        content = b"locked source"
        digest = hashlib.sha512(content).hexdigest()
        name = digest + ".tgz"
        path = self.root / "npm" / name
        materials["write"](path, content)
        args = self.root, "npm", name, digest, "https://registry.npmjs.org/test"
        self.assertEqual(materials["download"](*args), path)
        path.write_bytes(b"wrong source")
        with self.assertRaisesRegex(SystemExit, "Wrong cache digest"):
            materials["download"](*args)

    def worker_fixture(self):
        root = self.root
        (root / "tool").mkdir()
        shutil.copy(tool / "linux-worker.py", root / "tool")
        packages = {"": {}}
        entries = []
        generator = "node_modules/@build/generator"
        for path, version in [("node_modules/@test/lib", "1.0.0"),
                              ("node_modules/parent/node_modules/@test/lib", "2.0.0"),
                              (generator, "3.0.0"), ("node_modules/tool", "4.0.0"),
                              ("node_modules/platform", "5.0.0")]:
            name = path.split("node_modules/")[-1]
            metadata = dict(name=name, version=version, license="Apache-2.0")
            data = io.BytesIO()
            with tarfile.open(fileobj=data, mode="w:gz") as tar:
                add(tar, "package/package.json", json.dumps(metadata).encode())
                add(tar, "package/LICENSE", apache)
                if path == generator:
                    add(tar, "package/THIRD-PARTY-LICENSE", b"third-party terms")
                    add(tar, "package/ThirdPartyNotices.txt", b"notices")
            digest = hashlib.sha512(data.getvalue())
            integrity = "sha512-" + base64.b64encode(digest.digest()).decode()
            url = f"https://registry.npmjs.org/{name}/-/{name.split('/')[-1]}-{version}.tgz"
            packages[path] = dict(version=version, license="Apache-2.0", resolved=url, integrity=integrity,
                                  dev=path == generator or name == "tool", optional=name == "platform")
            materials["write"](root / "npm" / (digest.hexdigest() + ".tgz"), data.getvalue())
            if name not in ("tool", "platform"):
                entries.append(dict(metadata, path=path, integrity=integrity, files=[path + "/LICENSE"]))
        lock = root / "cloudflare/package-lock.json"
        materials["save"](lock, dict(packages=packages))
        materials["save"](root / "ux/package-lock.json",
                          {"packages": {"node_modules/tool": packages["node_modules/tool"]}})
        return dict(source="fixture", missing=[], lockSHA256=materials["sha256"](lock),
                    modules={"index.js": ["node_modules/@test/lib/main.js", "\0virtual:entry"],
                             "assets/lazy.js": ["node_modules/parent/node_modules/@test/lib/index.js"]},
                    generated={"\0virtual:entry": generator, "\0virtual:cloudflare/export-types": generator},
                    packages=entries)

    def test_worker_notices_use_pinned_guix_not_host_node(self):
        root = self.root
        manifest = self.worker_fixture()
        shutil.copy(tool / "linux-materials.py", root / "tool")
        shutil.copy(tool.parent / "channels.scm", root)
        notices = root / "cloudflare/.cloudflare/notices"
        materials["save"](notices / "SOURCE.json", manifest)
        (root / "guix").write_text(f"#!{sys.executable}\n" + """
from pathlib import Path
import sys
args = sys.argv[1:]
assert args[:2] == ["time-machine", "-C"] and Path(args[2]).samefile("../channels.scm")
assert {"shell", "--pure", "node@26.12.1", "git"} <= set(args)
assert args[-4:] == ["--", "node", "notices.mjs", "--check"]
Path(".cloudflare/notices/THIRD-PARTY.txt").write_text("notice")
""")
        (root / "guix").chmod(0o755)
        # PATH contains only Guix. A direct invocation of node must fail.
        subprocess.run([sys.executable, "-c", """
from pathlib import Path
import runpy
collector = runpy.run_path("tool/linux-materials.py")
inputs = collector["worker_notices"](Path("out"), "fixture")
collector["npm_sources"](inputs, Path("."), Path("out"), [], {})
"""], env=dict(os.environ, PATH=str(root)), cwd=root, check=True)
        self.assertEqual((root / "out/THIRD-PARTY.txt").read_text(), "notice")
        self.assertEqual((root / "out/SOURCE.json").read_bytes(), (notices / "SOURCE.json").read_bytes())
        self.assertEqual({str(f.relative_to(root / "out/npm")) for f in (root / "out/npm").rglob("LICENSE")},
                         {"@test/lib@1.0.0/LICENSE", "@test/lib@2.0.0/LICENSE", "@build/generator@3.0.0/LICENSE"})
        generator = root / "out/npm/@build/generator@3.0.0"
        self.assertEqual((generator / "THIRD-PARTY-LICENSE").read_bytes(), b"third-party terms")
        self.assertEqual((generator / "ThirdPartyNotices.txt").read_bytes(), b"notices")

    def test_worker_package_paths_exactly_cover_modules(self):
        manifest = self.worker_fixture()
        registry = runpy.run_path(self.root / "tool/linux-worker.py")["npm_registry"]
        entries = manifest["packages"]
        for entry in entries:
            with self.subTest(omit=entry["path"]), self.assertRaisesRegex(SystemExit, "Worker npm paths"):
                registry(dict(manifest, packages=[e for e in entries if e != entry]), "fixture")
        for modules in (None, {}, {"index.js": []}, {"index.js": "invalid"},
                        {"index.js": manifest["modules"]["index.js"]}):
            with self.subTest(modules=modules), self.assertRaises(SystemExit):
                registry(dict(manifest, modules=modules), "fixture")
        for extra in ("node_modules/unknown/x", "node_modules/@test/lib/node_modules/unknown/x",
                      "node_modules/@test/lib/node_modules/missing-file", "node_modules/@test/lib/../x",
                      "\0virtual:unknown", None):
            modules = {**manifest["modules"], "assets/extra.js": [extra]}
            with self.subTest(extra=extra), self.assertRaises(SystemExit):
                registry(dict(manifest, modules=modules), "fixture")
        # An eliminated virtual module can reuse a rendered generator, but
        # cannot promote an ordinary library or an unbundled tool.
        tool_path = "node_modules/tool"
        lock = json.loads((self.root / "cloudflare/package-lock.json").read_bytes())
        tool_entry = dict(lock["packages"][tool_path], name="tool", path=tool_path, files=[tool_path + "/LICENSE"])
        for path, packages in [(entries[0]["path"], entries), (tool_path, entries + [tool_entry])]:
            generated = {**manifest["generated"], "\0virtual:cloudflare/export-types": path}
            with self.subTest(generator=path), self.assertRaisesRegex(SystemExit, "generator"):
                registry(dict(manifest, generated=generated, packages=packages), "fixture")

    def test_require_exact_worker_inputs(self):
        manifest = self.worker_fixture()
        registry = runpy.run_path(self.root / "tool/linux-worker.py")["npm_registry"]
        entries = manifest["packages"]
        without_packages = manifest.copy()
        del without_packages["packages"]
        with self.assertRaisesRegex(SystemExit, "Missing Worker npm inputs"):
            registry(without_packages, "fixture")
        for change in [dict(source="other"), dict(lockSHA256="wrong"), dict(missing=["lib"]),
                       dict(packages=[]), dict(packages=None), dict(packages={}), dict(packages=[None]),
                       dict(packages=entries * 2), dict(packages=entries[:-1]), dict(generated=None)]:
            with self.subTest(change=change), self.assertRaises(SystemExit):
                registry(dict(manifest, **change), "fixture")
        for field in ("path", "name", "version", "integrity", "license", "files"):
            for value in (None, "", "wrong"):
                with self.subTest(field=field, value=value), self.assertRaises(SystemExit):
                    bad = dict(entries[1], **{field: value})
                    registry(dict(manifest, packages=[entries[0], bad, entries[-1]]), "fixture")
        # Even matching metadata cannot authorize an invalid digest. Pins
        # for tools not included in the archive must also remain usable.
        lock = self.root / "cloudflare/package-lock.json"
        original = json.loads(lock.read_bytes())
        for path in (entries[0]["path"], "node_modules/tool"):
            for integrity in ("sha512-!", "sha512-YQ==", "sha1-YQ==", None):
                with self.subTest(path=path, integrity=integrity), self.assertRaisesRegex(SystemExit, "npm source"):
                    bad = dict(original["packages"][path], integrity=integrity)
                    materials["save"](lock, {"packages": {**original["packages"], path: bad}})
                    changed = [dict(e, integrity=integrity) if e["path"] == path else e for e in entries]
                    registry(dict(manifest, packages=changed, lockSHA256=materials["sha256"](lock)), "fixture")

    def font_fixture(self):
        root = self.root
        (root / "tool").mkdir()
        (root / "app/fonts").mkdir(parents=True)
        for script in ("linux-build", "linux-bundle.py", "linux-materials.py", "linux-stamp.py",
                       "linux-notices.py", "SOURCE.txt"):
            shutil.copy(tool / script, root / "tool")
        shutil.copy(tool.parent / "LICENSE", root)
        # A newly declared notice must get the same checks as the original set.
        spec = yaml.safe_load((tool.parent / "app/pubspec.yaml").read_bytes())
        spec["flutter"]["assets"].append("fonts/New-LICENSE.txt")
        (root / "app/pubspec.yaml").write_text(yaml.safe_dump(spec))
        (root / "app/fonts/New-LICENSE.txt").write_bytes(mit)
        for font in (tool.parent / "app/fonts").glob("*-LICENSE.txt"):
            shutil.copy(font, root / "app/fonts")
        # Distinct stand-ins make swapped faces detectable without repacking
        # the full emoji font for every negative case.
        for name in text_fonts:
            (root / "app/fonts" / name).write_bytes(name.encode())
        # Pin the miniature SDK font in the fixture checkout, like the real one.
        icons = "MaterialIcons-Regular.otf"
        (root / "app/fonts/MaterialIcons.sha256").write_text(
            f"{hashlib.sha256(b'icons').hexdigest()}  {icons}\n")
        return icons

    def test_font_notice_inventory(self):
        self.font_fixture()
        pubspec = self.root / "app/pubspec.yaml"
        spec = yaml.safe_load(pubspec.read_bytes())
        extra = self.root / "app/fonts/Extra-LICENSE.txt"
        script = self.root / "tool/linux-bundle.py"
        # Removing the declaration as well must not hide a missing notice.
        for family in ("Roboto", "DejaVu", "NotoColorEmoji", "MaterialIcons"):
            notice = extra.parent / f"{family}-LICENSE.txt"
            notice.unlink()
            spec["flutter"]["assets"].remove("fonts/" + notice.name)
            pubspec.write_text(yaml.safe_dump(spec))
            with self.subTest(family=family), self.assertRaisesRegex(SystemExit, notice.name):
                runpy.run_path(script)
            shutil.copy(tool.parent / "app/fonts" / notice.name, notice)
            spec["flutter"]["assets"].append("fonts/" + notice.name)
        pubspec.write_text(yaml.safe_dump(spec))
        extra.write_bytes(mit)
        with self.assertRaisesRegex(SystemExit, extra.name):
            runpy.run_path(script)
        spec["flutter"]["assets"].append("fonts/" + extra.name)
        pubspec.write_text(yaml.safe_dump(spec))
        extra.unlink()
        with self.assertRaisesRegex(SystemExit, extra.name):
            runpy.run_path(script)
        for file in extra.parent.glob("*-LICENSE.txt"):
            file.unlink()
        spec["flutter"]["assets"] = []
        pubspec.write_text(yaml.safe_dump(spec))
        with self.assertRaisesRegex(SystemExit, "font notices"):
            runpy.run_path(script)

    def build_release(self):
        # Run the build entry point against a tiny checkout with stand-ins
        # for the compilers and the large SDK font.
        icons = self.font_fixture()
        root = self.root
        arch = {"x86_64": "x64", "aarch64": "arm64"}[os.uname().machine]
        (root / ".gitignore").write_text("/app/build/\n/target/\n")
        (root / "app/tool").mkdir()
        (root / "ux").mkdir(exist_ok=True)
        (root / "ux/test.py").write_text("""
import os, sys
assert os.environ["LOOPBACK"] == "1"
assert os.environ["FLUTTER"] == "flutter"
assert sys.argv[1:] in ([], ["--network"])
if os.environ.get("FAIL") == ("bombadil-network" if sys.argv[1:] else "bombadil"):
    sys.exit(1)
""")
        (root / "doc/vectors").mkdir(parents=True)
        for script in ("safe-event", "general", "general-seal", "removal"):
            (root / f"doc/vectors/{script}.py").write_text(f"""
import os, sys
assert sys.argv[1:] == ["--check"]
if os.environ.get("FAIL") == "{script} drift":
    sys.exit("{script} vector drift")
""")
        shutil.copy(tool.parent / "app/tool/linux-test", root / "app/tool")
        (root / "bin").mkdir(exist_ok=True)
        for name, body in {
            "rustc": "echo 'test compiler'",
            "bin/util_tests": """
test "$1" = --gtest_filter=Cache.List
test "$2" = --gtest_output=json:report.json
test "$PWD" != "$GUIX_ENVIRONMENT"
case ${FAIL-} in
    failed-mesa) exit 1 ;;
    empty-mesa) echo '{"testsuites":[]}' > report.json; exit ;;
    skipped-mesa) result=SKIPPED ;;
    *) result=COMPLETED ;;
esac
echo '{"testsuites":[{"name":"Cache","testsuite":[{"name":"List","result":"'"$result"'"}]}]}' > report.json
""",
            "older peer": "echo older",
            "tool/linux-loopback": 'export LOOPBACK=1\nexec "$@"',
            "loader": """
test "$1" = --list
echo "lib.so => $GUIX_ENVIRONMENT/loader (0x1234)"
""",
            "patchelf": """
case $1 in
    --print-interpreter) echo "$GUIX_ENVIRONMENT/loader" ;;
    --print-rpath)
        if [ "${FAIL-}" = rpath ]; then echo "$GUIX_ENVIRONMENT/ephemeral"; else echo '$ORIGIN'; fi ;;
    --set-rpath)
        test "$2" = "$GUIX_ENVIRONMENT"
        echo patched >> "$3" ;;
    *) exit 2 ;;
esac""",
            "cargo": """
test -x "$RUSTC"
case $1 in
    metadata)
        echo '{"workspace_root":"/build","packages":[{"source":null},{"source":"registry","manifest_path":"/cache with space/registry/src/-abc/pkg-1/Cargo.toml"}]}' ;;
    test)
        test "$LOOPBACK" = 1
        case " $* " in
            *" -p lalia-core --test safe_event_vectors --test general_vectors --test removal_vectors "*)
                test "${FAIL-}" != vectors
                echo 'test result: ok. 2 passed; 0 failed;'
                echo 'test result: ok. 3 passed; 0 failed;'
                if [ "${FAIL-}" != missing ]; then echo 'test result: ok. 1 passed; 0 failed;'; fi ;;
            *" -p lalia-core --lib "*)
                for filter in signed:: history:: roster:: folders:: voice:: document::tests::note_run_seed_heads; do
                    case " $* " in *" $filter "*) ;; *) exit 2 ;; esac
                done
                test "${FAIL-}" != core
                echo 'test signed::fixture ... ok'
                echo 'test history::fixture ... ok'
                if [ "${FAIL-}" != seed ]; then echo 'test document::tests::note_run_seed_heads ... ok'; fi
                if [ "${FAIL-}" != filter ]; then echo 'test roster::fixture ... ok'; fi
                if [ "${FAIL-}" != inline ]; then echo 'test folders::tests::fixture ... ok'; fi
                if [ "${FAIL-}" != pages ]; then echo 'test folders::pages::tests::fixture ... ok'; fi
                if [ "${FAIL-}" != voice ]; then echo 'test voice::fixture ... ok'; fi
                echo 'test result: ok. 7 passed; 0 failed;' ;;
            *" -p lalia-voice --lib --features opus "*)
                if [ "${FAIL-}" != voice-opus ]; then echo 'test codec::fixture ... ok'; fi
                echo 'test rate::fixture ... ok'
                if [ "${FAIL-}" != voice-jitter ]; then echo 'test jitter::fixture ... ok'; fi
                if [ "${FAIL-}" != voice-mix ]; then echo 'test mix::fixture ... ok'; fi
                if [ "${FAIL-}" != voice-wire ]; then echo 'test wire::fixture ... ok'; fi
                if [ "${FAIL-}" != voice-capture ]; then echo 'test capture::fixture ... ok'; fi
                if [ "${FAIL-}" != voice-device ]; then echo 'test engine::device::fixture ... ok'; fi
                echo 'test result: ok. 7 passed; 0 failed;' ;;
            *" -p lalia "*" --bin lalia-peer -- --ignored --exact network::direct::blocks::historical::historical_reader_pauses_on_a_pending_import_without_replacing_the_head ")
                test "$LALIA_PRE_IMPORT_PEER" = "$PWD/pre import"
                test "${FAIL-}" != block-import
                if [ "${FAIL-}" = empty-import ]; then
                    echo 'test result: ok. 0 passed; 0 failed;'
                else
                    echo 'test result: ok. 1 passed; 0 failed;'
                fi ;;
            *" -p lalia "*" --test network_peers -- --ignored --exact notes::single_note_reader_never_merges_another_document_into_notes ")
                test "$LALIA_PRE_IMPORT_PEER" = "$PWD/pre import"
                test "$(cat "$LALIA_PEER")" = "lalia-peer
patched"
                test "${FAIL-}" != named-notes
                echo 'test result: ok. 1 passed; 0 failed;' ;;
            *" -p lalia "*" --test network_peers -- --ignored --exact local_history::historical_writers_refuse_sqlite_profiles ")
                test "$LALIA_PRE_SEGMENT_PEER" = "$PWD/pre import"
                test "$LALIA_PRE_REACTION_PEER" = "$PWD/older peer"
                test "$LALIA_LEVEL_2_PEER" = "$PWD/level two"
                test "${FAIL-}" != sqlite-refusal
                echo 'test result: ok. 1 passed; 0 failed;' ;;
            *" -p lalia "*" --test sqlcipher -- --ignored --exact packaged_sqlcipher ")
                test "$OPENSSL_CONF:$OPENSSL_MODULES:$OPENSSL_ENGINES" = /dev/null:/dev/null:/dev/null
                test "${FAIL-}" != sqlcipher
                if [ "${FAIL-}" = empty-sqlcipher ]; then
                    echo 'test result: ok. 0 passed; 0 failed;'
                else
                    echo 'test result: ok. 1 passed; 0 failed;'
                fi ;;
            *" -p lalia "*" --bin lalia-peer "*)
                case " $* " in *" --lib "*) ;; *) exit 2 ;; esac
                for suite in text_only text_routes network_peers network_sync network_governance; do
                    case " $* " in *" --test $suite "*) ;; *) exit 2 ;; esac
                done
                test "$(cat "$LALIA_NEXT_PEER")" = next
                test "$(cat "$LALIA_PEER")" = "lalia-peer
patched"
                test "${FAIL-}" != rust
                echo 'test blob::fixture ... ok'
                if [ "${FAIL-}" != library-filter ]; then echo 'test network_sync::fixture ... ok'; fi
                if [ "${FAIL-}" != database ]; then echo 'test network_log::database::tests::fixture ... ok'; fi
                if [ "${FAIL-}" != reviewed ]; then echo 'test blob::network::reviewed::tests::fixture ... ok'; fi
                if [ "${FAIL-}" != measured ]; then echo 'test blob::network::reviewed::archive::tests::fixture ... ok'; fi
                if [ "${FAIL-}" != page-store ]; then echo 'test folder_pages::tests::fixture ... ok'; fi
                if [ "${FAIL-}" != stamp-index ]; then echo 'test library::tree::index::tests::fixture ... ok'; fi
                if [ "${FAIL-}" != provider ]; then echo 'test network::attachments::live::provider_tests::fixture ... ok'; fi
                for suite in lib peer text_only text_routes network_peers network_sync network_governance; do
                    if [ "${FAIL-}" = empty ] && [ "$suite" = network_governance ]; then
                        echo 'test result: ok. 0 passed; 0 failed;'
                    else
                        echo 'test result: ok. 1 passed; 0 failed;'
                    fi
                done ;;
            *" -p lalia "*" --test network_peers -- --ignored --exact controls::holder_grant_pauses_level_two_readers ")
                test "$LALIA_LEVEL_2_PEER" = "$PWD/level two"
                test "$(cat "$LALIA_PEER")" = "lalia-peer
patched"
                test "${FAIL-}" != holder-upgrade
                echo 'test result: ok. 1 passed; 0 failed;' ;;
            *" -p lalia "*" --test network_peers -- --ignored --exact ordinary::an_older_courier_forwards_the_grant_and_opaque_reaction ")
                test "$LALIA_PRE_REACTION_PEER" = "$PWD/older peer"
                test "$(cat "$LALIA_PEER")" = "lalia-peer
patched"
                test "${FAIL-}" != reaction-courier
                if [ "${FAIL-}" = empty-courier ]; then
                    echo 'test result: ok. 0 passed; 0 failed;'
                else
                    echo 'test result: ok. 1 passed; 0 failed;'
                fi ;;
            *) exit 2 ;;
        esac ;;
    build)
        case "$CARGO_ENCODED_RUSTFLAGS" in
            *"--remap-path-prefix=/build=/lalia"*"--remap-path-prefix=/cache with space/registry/src/-abc=/cargo/src") ;;
            *) exit 2 ;;
        esac
        if [ -n "${LALIA_TEST_NEXT_CHAT-}" ]; then
            while [ "$1" != --target-dir ]; do shift; done
            test "$2" != "$CARGO_TARGET_DIR"
            mkdir -p "$2/release"
            echo next > "$2/release/lalia-peer"
            chmod +x "$2/release/lalia-peer"
        else
            mkdir -p "$CARGO_TARGET_DIR/release"
            for driver in lalia-core lalia-peer; do
                echo "$driver" > "$CARGO_TARGET_DIR/release/$driver"
            done
            if [ "${FAIL-}" = trial-peer ] || [ "${FAIL-}" = trial-core ]; then
                echo LALIA_STORAGE_TRIAL >> "$CARGO_TARGET_DIR/release/lalia-${FAIL#trial-}"
            fi
            if [ "${FAIL-}" = crash-peer ] || [ "${FAIL-}" = crash-core ]; then
                echo LALIA_CRASH_TESTS >> "$CARGO_TARGET_DIR/release/lalia-${FAIL#crash-}"
            fi
        fi ;;
esac""",
            "cmake": f"""
test "$*" = "--build app/build/linux/{arch}/release --target check_voice"
test "${{FAIL-}}" != voice-apm""",
            "pkg-config": "exit 0",
            "flutter": f"""
test "$1 $2" = "--no-version-check --suppress-analytics"
shift 2
case $1 in
  --version) echo 'Flutter 3.41.4 test' ;;
  pub) test "$*" = "pub get --offline --enforce-lockfile" ;;
  test)
    test "$LOOPBACK" = 1
    case " $* " in
      *" test/scale_test.dart "*) test "${{FAIL-}}" != scale ;;
      *" test/ux_property_test.dart "*)
        for suite in model enter stack key_fence addressed composer_isolation composer_emoji density keyboard pointer display ident \
            network_ui direct_messages transcript discord message_line discord_channels members friend_networks voice commands command_model native_protocol native_channels \
            network_connection network_drafts \
            network_files network_folders network_watch player_property media_controls file_view file_offer \
            calendar notes_app sidebar gap_property links markdown_view notes_writer; do
            case " $* " in *" test/${{suite}}_test.dart "*) ;; *) exit 2 ;; esac
        done
        test "${{FAIL-}}" != ui-properties ;;
      *)
        test "$LALIA_PEER" = "$PWD/build/linux/{arch}/release/bundle/lalia-peer"
        test "$(cat "$LALIA_NEXT_PEER")" = next
        for arg in --run-skipped test/peers_test.dart test/calendar_peers_test.dart test/text_peers_test.dart test/network_peers_test.dart \
            test/network_notes_peers_test.dart test/network_calendar_peers_test.dart test/network_watch_peers_test.dart \
            test/network_pairing_test.dart test/network_pairing_screen_test.dart test/network_signup_test.dart test/differential_test.dart; do
            case " $* " in *" $arg "*) ;; *) exit 2 ;; esac
        done
        test "${{FAIL-}}" != paired ;;
    esac
    python3 - "$@" <<'PY'
import json, os, sys
path, = [a.split("json:", 1)[1] for a in sys.argv if a.startswith("--file-reporter=json:")]
with open(path, "w") as report:
    for i, name in enumerate(a for a in sys.argv if a.endswith(".dart")):
        if name == "test/network_pairing_screen_test.dart" and os.environ.get("FAIL") == "missing-pairing":
            continue
        fail = os.environ.get("FAIL") if name == "test/network_folders_test.dart" else None
        print(json.dumps(dict(type="suite", suite=dict(id=i, path=name))), file=report)
        print(json.dumps(dict(type="testStart", test=dict(id=i, suiteID=i))), file=report)
        print(json.dumps(dict(type="testDone", testID=i, result="success",
                              hidden=fail == "empty-ui", skipped=fail == "skipped-ui")), file=report)
    if os.environ.get("FAIL") != "truncated-ui":
        print(json.dumps(dict(type="done", success=True)), file=report)
PY
    exit 0 ;;
  build) mkdir -p build/linux/{arch}/release/bundle/data
    cd build/linux/{arch}/release/bundle
    mkdir -p data/flutter_assets/fonts
    case " $* " in
      *" --no-tree-shake-icons "*) printf '%s' "${{FIXTURE_ICONS-icons}}" ;;
      *) printf subset ;;
    esac > data/flutter_assets/fonts/{icons}
    cp "$CARGO_TARGET_DIR/release/lalia-core" "$CARGO_TARGET_DIR/release/lalia-peer" .
    if [ "${{FAIL-}}" = stale ]; then echo stale > lalia-peer; fi
    echo runner > lalia
    chmod +x lalia lalia-core lalia-peer
    mkdir -p lib
    echo app > lib/libapp.so
    printf '\\177ELFplugin' > lib/libplugin.so
    if [ "${{FAIL-}}" = builder ]; then echo "$PWD/registrant.dart" >> lib/libapp.so; fi
    if [ "${{FAIL-}}" = voice-hook ]; then echo LALIA_TEST_UNDERRUN >> lalia; fi
    if [ "${{FAIL-}}" = player-hook ]; then echo lalia-starved >> lalia; fi
    if [ "${{FAIL-}}" = trial-app ]; then echo LALIA_STORAGE_TRIAL >> lib/libapp.so; fi
    if [ "${{FAIL-}}" = asset ]; then echo "$LALIA_CHECKOUT/app"; else echo app; fi > data/flutter_assets/path
    printf fixture > lib/libflutter_linux_gtk.so
    printf fixture > data/icudtl.dat ;;
  *) exit 2 ;;
esac""",
        }.items():
            (root / name).write_text("#!/bin/sh\nset -eu\n" + body + "\n")
            (root / name).chmod(0o755)
        (root / "level two").write_text("level two")
        (root / "level two").chmod(0o755)
        (root / "pre import").write_text("pre import")
        (root / "pre import").chmod(0o755)
        (root / "tool/test-member-relay.py").write_text(f"""
import os, sys
from pathlib import Path
assert os.environ["LOOPBACK"] == "1"
assert sys.argv[1:] == ["relay fixture", "--release"]
peer = Path(os.environ["LALIA_PEER"])
assert peer == Path.cwd() / "app/build/linux/{arch}/release/bundle/lalia-peer"
assert peer.read_text().splitlines() == ["lalia-peer", "patched"]
if os.environ.get("FAIL") == "member-relay":
    sys.exit(1)
""")
        (root / "tool/linux-voice.py").write_text(f"""
import os, sys
assert os.environ["LOOPBACK"] == "1"
assert sys.argv[1:] == ["app/build/linux/{arch}/release/runner/worker_check"]
if os.environ.get("FAIL") == "voice-pulse":
    sys.exit(1)
""")
        # The installed voice check imports a sibling module. Writing its
        # bytecode into tool/ would dirty the checkout just before stamping.
        (root / "tool/linux-call.py").write_text("")
        (root / "tool/linux-player.py").write_text("""
import os, sys
from importlib import import_module
from pathlib import Path
import_module("linux-call")
assert os.environ["LOOPBACK"] == "1"
assert sys.argv[2:] == ["--gate", "flutter", "--media"]
assert not (Path(sys.argv[1]) / "data/lalia-build.txt").exists()
if os.environ.get("FAIL") == "playback":
    sys.exit(1)
if os.environ.get("FAIL") == "changed":
    Path("changed").touch()
if os.environ.get("FAIL") == "replaced":
    (Path(sys.argv[1]) / "lib/libapp.so").write_bytes(b"another app")
""")

        def git(*args):
            return subprocess.check_output(["git", *args], cwd=root, text=True).strip()

        git("init", "-q")
        git("add", ".")
        git("-c", "user.name=Test", "-c", "user.email=test@example.org",
            "commit", "-qm", "fixture", "--no-gpg-sign")
        revision = git("rev-parse", "HEAD")
        outside = root.parent / (root.name + "-outside")
        outside.symlink_to(root, target_is_directory=True)
        self.addCleanup(outside.unlink)
        env = dict(os.environ, PATH=f"{root}:{os.environ['PATH']}", GUIX_ENVIRONMENT=str(root),
                   RUSTC="rustc", CARGO_TARGET_DIR="target", LALIA_TEST_RELAY="relay fixture",
                   LALIA_CHECKOUT=str(outside),
                   LALIA_LEVEL_2_PEER=str(root / "level two"),
                   LALIA_PRE_IMPORT_PEER=str(root / "pre import"),
                   LALIA_PRE_REACTION_PEER=str(root / "older peer"))
        subprocess.run(["tool/linux-build", "flutter", "release", "--check-playback"],
                       cwd=root, env=env, check=True)
        stamp = root / f"app/build/linux/{arch}/release/bundle/data/lalia-build.txt"
        return stamp, env, revision, arch, icons

    @unittest.skipUnless(os.uname().machine == "x86_64", "only x86_64 has this backend")
    def test_release_library_has_the_signature_backend(self):
        # The release flags replace those of .cargo/config.toml, so linux-build
        # has to repeat them, and to look at the library it got.
        root = self.root
        for directory in ("tool", ".cargo", "app"):
            (root / directory).mkdir()
        shutil.copy(tool / "linux-build", root / "tool")
        shutil.copy(tool.parent / ".cargo/config.toml", root / ".cargo")
        for name, body in {
            "rustc": "echo 'test compiler'",
            "pkg-config": "exit 0",
            "flutter": """
case "$3" in
    --version) echo 'Flutter 3.41.4 test' ;;
    *) echo "Reached Flutter" >&2; exit 1 ;;
esac""",
            "cargo": """
case "$*" in
    "metadata "*)
        echo '{"workspace_root":"/build","packages":[{"source":"registry","manifest_path":"/registry/src/-abc/pkg-1/Cargo.toml"}]}' ;;
    "build --frozen -p lalia-api --release")
        printf %s "$CARGO_ENCODED_RUSTFLAGS" > flags
        mkdir -p "$CARGO_TARGET_DIR/release"
        echo "$SYMBOL" > "$CARGO_TARGET_DIR/release/liblalia_api.so" ;;
    *) exit 2 ;;
esac""",
        }.items():
            (root / name).write_text("#!/bin/sh\nset -eu\n" + body + "\n")
            (root / name).chmod(0o755)
        env = dict(os.environ, PATH=f"{root}:{os.environ['PATH']}", GUIX_ENVIRONMENT=str(root),
                   RUSTC="rustc", RUSTFLAGS="-C debuginfo=0")
        for name in ("CARGO_ENCODED_RUSTFLAGS", "CARGO_TARGET_DIR"):
            env.pop(name, None)
        backend = "Missing the AVX-512 signature backend"
        for symbol in ("spec_avx512ifma_avx512vl", "spec_avx2"):
            with self.subTest(symbol=symbol):
                result = subprocess.run(["tool/linux-build", "flutter", "release"], cwd=root,
                                        env=dict(env, SYMBOL=symbol), capture_output=True, text=True)
                has = symbol != "spec_avx2"
                self.assertEqual("Reached Flutter" in result.stderr, has, result.stderr)
                self.assertEqual(backend in result.stderr, not has, result.stderr)
        self.assertEqual((root / "flags").read_text().split("\x1f"), [
            "-C", "debuginfo=0", "--cfg", 'curve25519_dalek_backend="avx512"',
            "--remap-path-prefix=/build=/lalia", "--remap-path-prefix=/registry/src/-abc=/cargo/src"])

    def test_release_stamp(self):
        stamp, env, revision, _, icons = self.build_release()
        checked = stamp.read_bytes()
        self.assertEqual(checked.splitlines()[0], f"revision {revision}".encode())
        self.assertTrue(checked.endswith(checks))
        for name in ("lalia", "lalia-peer", "lalia-core", "lib/libapp.so", "lib/libplugin.so",
                     "lib/libflutter_linux_gtk.so", "data/icudtl.dat"):
            digest = hashlib.sha256((stamp.parent.parent / name).read_bytes()).hexdigest()
            self.assertIn(f"{digest}  {name}\n".encode(), checked)
        command = ["tool/linux-build", "flutter", "release"]
        for checkout in (".", "/opt/lalia", str(self.root.parent)):
            with self.subTest(checkout=checkout):
                stamp.write_bytes(checked)
                result = subprocess.run([*command, "--check-playback"], cwd=self.root,
                                        env=dict(env, LALIA_CHECKOUT=checkout), capture_output=True, text=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("LALIA_CHECKOUT", result.stderr)
                self.assertFalse(stamp.exists())
        for older in (None, "older peer", self.root / "missing", self.root / "LICENSE", self.root):
            with self.subTest(older=older):
                stamp.write_bytes(checked)
                invalid = env.copy()
                if older is None:
                    del invalid["LALIA_PRE_REACTION_PEER"]
                else:
                    invalid["LALIA_PRE_REACTION_PEER"] = str(older)
                result = subprocess.run([*command, "--check-playback"], cwd=self.root,
                                        env=invalid, capture_output=True, text=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("LALIA_PRE_REACTION_PEER", result.stderr)
                self.assertFalse(stamp.exists())
        for failure in ("empty-mesa", "skipped-mesa", "failed-mesa",
                        "safe-event drift", "general drift", "general-seal drift", "removal drift",
                        "vectors", "missing", "core", "seed", "filter", "inline", "pages", "empty", "stale", "rust", "builder", "rpath",
                        "asset", "trial-peer", "trial-app", "trial-core",
                        "crash-peer", "crash-core",
                         "reaction-courier", "empty-courier", "holder-upgrade", "block-import", "empty-import", "named-notes",
                         "sqlite-refusal", "sqlcipher", "empty-sqlcipher",
                        "member-relay", "paired", "playback", "voice", "voice-apm", "voice-opus",
                        "voice-jitter", "voice-mix", "voice-wire", "voice-capture", "voice-device", "voice-pulse", "voice-hook", "player-hook",
                        "library-filter", "database", "reviewed", "measured", "page-store", "stamp-index", "provider",
                        "ui-properties", "empty-ui", "skipped-ui", "truncated-ui",
                        "missing-pairing", "scale", "bombadil", "bombadil-network", "replaced", "changed"):
            with self.subTest(failure=failure):
                stamp.write_bytes(checked)
                result = subprocess.run([*command, "--check-playback"], cwd=self.root,
                                        env=dict(env, FAIL=failure), capture_output=True, text=True)
                self.assertNotEqual(result.returncode, 0)
                if failure in ("empty-mesa", "skipped-mesa"):
                    self.assertIn("Missing or skipped Mesa Cache.List", result.stderr)
                if failure in ("builder", "rpath", "asset"):
                    self.assertIn("runtime search path" if failure == "rpath" else "Builder path", result.stderr)
                if failure == "voice-hook":
                    self.assertIn("Voice starvation test hook", result.stderr)
                if failure == "player-hook":
                    self.assertIn("Player starvation test hook", result.stderr)
                if failure in ("trial-peer", "trial-app", "trial-core"):
                    self.assertIn("Storage trial in release binary", result.stderr)
                if failure in ("crash-peer", "crash-core"):
                    self.assertIn("Crash tests in release binary", result.stderr)
                if failure.endswith(" drift"):
                    self.assertIn(failure.replace(" drift", " vector drift"), result.stderr)
                if failure in ("missing", "seed", "filter", "inline", "pages", "empty", "empty-courier", "empty-import", "empty-ui",
                               "empty-sqlcipher",
                               "library-filter", "database", "reviewed", "measured", "page-store", "stamp-index", "provider"):
                    self.assertIn("Missing", result.stderr)
                if failure == "skipped-ui":
                    self.assertIn("Skipped or failed UI test", result.stderr)
                if failure == "truncated-ui":
                    self.assertIn("Incomplete UI test report", result.stderr)
                if failure == "replaced":
                    self.assertIn("Bundle changed", result.stderr)
                if failure == "stale":
                    self.assertIn("shipping driver", result.stderr)
                self.assertFalse(stamp.exists())
        (self.root / "changed").unlink()
        stamp.write_bytes(checked)
        del env["LALIA_PRE_REACTION_PEER"]
        del env["LALIA_LEVEL_2_PEER"]
        del env["LALIA_PRE_IMPORT_PEER"]
        del env["LALIA_TEST_RELAY"]
        subprocess.run(command, cwd=self.root, env=env, check=True)
        self.assertTrue(stamp.read_bytes().endswith(b"checks none\n"))
        result = subprocess.run(command, cwd=self.root, env=dict(env, FIXTURE_ICONS="wrong"),
                                capture_output=True, text=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(icons, result.stdout)
        self.assertFalse(stamp.exists())
        (self.root / "rustc").write_text("#!/bin/sh\necho 'other compiler'\n")
        subprocess.run(command, cwd=self.root, env=env, check=True)
        self.assertIn("revision unverified\n", stamp.read_text())

    def test_extracted_bundle_count(self):
        store = self.root / "gnu/store"
        store.mkdir(parents=True)
        for count in (0, 2):
            for index in range(count):
                (store / f"{index}-lalia").mkdir()
            result = subprocess.run([sys.executable, tool / "linux-bundle.py", self.root],
                                    capture_output=True, text=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(f"gnu/store/*-lalia path, found {count}", result.stderr)
            self.assertNotIn("Traceback", result.stderr)

    def test_packed_and_extracted_notices(self):
        stamp, _, revision, arch, icons = self.build_release()
        root = self.root
        archive = root / "pack.tar.gz"
        sdk = root / "bin/cache/artifacts"
        sdk_icons = sdk / "material_fonts" / icons
        materials["write"](sdk_icons, b"icons")
        unpacked = root / "unpacked"
        bundle = unpacked / "gnu/store/test-lalia/bin"
        shutil.copytree(stamp.parent.parent, bundle)
        # The relocation gate expects a store path; the collector checks
        # the real build stamp against the fixture compiler on disk.
        installed = bundle / "data/lalia-build.txt"
        installed.write_bytes(stamp.read_bytes().replace(bytes(root / "rustc"), b"/gnu/store/rust/bin/rustc"))
        for directory, name in [("lib", "libflutter_linux_gtk.so"), ("data", "icudtl.dat")]:
            suffix = "-release" if directory == "lib" else ""
            materials["write"](sdk / "engine" / f"linux-{arch}{suffix}" / name, b"fixture")
        assets = bundle / "data/flutter_assets"
        for font in (root / "app/fonts").glob("*-LICENSE.txt"):
            shutil.copy(font, assets / "fonts")
        for name in text_fonts:
            shutil.copy(root / "app/fonts" / name, assets / "fonts")
        manifest = assets / "FontManifest.json"
        families = [
            {"family": "MaterialIcons", "fonts": [{"asset": "fonts/" + icons}]},
            *yaml.safe_load((root / "app/pubspec.yaml").read_bytes())["flutter"]["fonts"],
        ]
        manifest.write_text(json.dumps(families))
        notices = assets / "NOTICES.Z"
        notice = b"example\nlalia\n\n" + (root / "LICENSE").read_bytes()
        notices.write_bytes(gzip.compress(notice))
        packed = runpy.run_path(root / "tool/linux-materials.py")["packed"]

        def write_archive(extra="gcc-14.3.0-lib"):
            with tarfile.open(archive, "w:gz") as tar:
                add(tar, "./gnu/store/" + "c" * 32 + "-" + extra + "/payload", b"fixture")
                for path in sorted(bundle.rglob("*")):
                    if path.is_file() or path.is_symlink():
                        tar.add(stamp if path == installed else path,
                                arcname="./" + str(path.relative_to(unpacked)), recursive=False)
                for name in ("ffmpeg", "gst-libav"):
                    add(tar, f"./gnu/store/test-{name}-1/COPYING", b"fixture")

        def relocation():
            return subprocess.run([sys.executable, root / "tool/linux-bundle.py", unpacked],
                                  capture_output=True, text=True)

        def reject_extracted(message):
            result = relocation()
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(message, result.stderr)

        write_archive("gcc-14.3.0")
        with self.assertRaisesRegex(SystemExit, "Unexpected Linux runtime dependency"):
            packed(archive, root, revision, root / "rustc")
        for engine in ("pack-audit.so", "libfakechroot.so"):
            write_archive(engine)
            with self.assertRaisesRegex(SystemExit, "Unexpected Linux relocation engine"):
                packed(archive, root, revision, root / "rustc")
        write_archive()
        _, collected, _, evidence = packed(archive, root, revision, root / "rustc")
        self.assertEqual(collected, notice)
        self.assertEqual(evidence, stamp.read_bytes())
        result = relocation()
        self.assertEqual(result.returncode, 0, result.stderr)
        originals = {file: file.read_bytes() for file in (stamp, installed)}
        for old, new, message in [
            (checks, b"", "release checks"),
            (checks, b"checks none\n", "release checks"),
            (checks, b"checks signed-text paired upgrade playback\n", "release checks"),
            (checks, checks.replace(b"general-vectors ", b""), "release checks"),
            (checks, checks.replace(b"removal-vectors ", b""), "release checks"),
            (checks, checks.replace(b"folder-pages ", b""), "release checks"),
            (checks, checks.replace(b"reaction-courier ", b""), "release checks"),
            (b"sha256\n", b"", "SHA-256"),
            (b"  lib/libplugin.so\n", b"  lib/libapp.so\n", "SHA-256"),
            (revision.encode(), b"0" * 40, "revision"),
        ]:
            with self.subTest(replacement=new):
                for file, data in originals.items():
                    file.write_bytes(data.replace(old, new))
                write_archive()
                with self.assertRaisesRegex(SystemExit, message):
                    packed(archive, root, revision, root / "rustc")
                reject_extracted(message)
        for file, data in originals.items():
            file.write_bytes(data)
        for name in ("lalia", "lalia-peer", "lalia-core", "lib/libapp.so", "lib/libplugin.so",
                     "lib/libflutter_linux_gtk.so", "data/icudtl.dat"):
            with self.subTest(binary=name):
                file = bundle / name
                before = file.read_bytes()
                file.write_bytes(bytes([before[0] ^ 1]) + before[1:])
                write_archive()
                with self.assertRaisesRegex(SystemExit, "SHA-256"):
                    packed(archive, root, revision, root / "rustc")
                reject_extracted("SHA-256")
                file.write_bytes(before)
        extra = bundle / "lib/unlisted.so"
        extra.write_bytes(b"extra plugin")
        write_archive()
        with self.assertRaisesRegex(SystemExit, "SHA-256"):
            packed(archive, root, revision, root / "rustc")
        reject_extracted("SHA-256")
        extra.unlink()
        # A reused build tree can include test assets in the stamp itself.
        plugin = bundle / "lib/libplugin.so"
        for name in ("libhegel.so", "native_assets.json"):
            extra = plugin.with_name(name)
            plugin.rename(extra)
            for file, data in originals.items():
                file.write_bytes(data.replace(b"lib/libplugin.so", f"lib/{name}".encode()))
            write_archive()
            with self.subTest(test_asset=name):
                with self.assertRaisesRegex(SystemExit, "Test native asset"):
                    packed(archive, root, revision, root / "rustc")
                reject_extracted("Test native asset")
            extra.rename(plugin)
        for file, data in originals.items():
            file.write_bytes(data)
        driver = bundle / "lalia-peer"
        driver.unlink()
        driver.symlink_to(stamp.parent.parent / driver.name)
        write_archive()
        with self.assertRaisesRegex(SystemExit, "Invalid bundle member: .*lalia-peer"):
            packed(archive, root, revision, root / "rustc")
        reject_extracted("linked bundle member")
        driver.unlink()
        shutil.copy(stamp.parent.parent / driver.name, driver)
        for file, replacement, message in [
            (assets / "fonts/MaterialIcons-LICENSE.txt", None, "MaterialIcons-LICENSE.txt"),
            (assets / "fonts/MaterialIcons-LICENSE.txt", b"wrong", "Wrong bundled notice"),
            (assets / "fonts/New-LICENSE.txt", b"wrong", "Wrong bundled notice"),
            (bundle / "data/LICENSE", b"wrong", "Wrong bundled notice"),
            (bundle / "data/SOURCE.txt", b"wrong", "Wrong bundled notice"),
            (notices, gzip.compress(b"another package\n\nterms"), "lalia license"),
            (notices, gzip.compress(b"lalia\n\nwrong"), "lalia license"),
            (notices, gzip.compress(b"not-" + notice.removeprefix(b"example\n")), "lalia license"),
            (notices, gzip.compress(b"other\n\n" + notice), "lalia license"),
            (manifest, b"[]", "font family"),
            (manifest, json.dumps(families[:1] + families[2:]).encode(), "font family"),
            (manifest, json.dumps(families + families[:1]).encode(), "font family"),
            (assets / "fonts" / icons, b"subset", "Wrong Material Icons font"),
            (assets / "fonts/Roboto-Regular.ttf", None, "Roboto-Regular.ttf"),
            *((assets / "fonts" / name, b"changed", "Wrong bundled font") for name in text_fonts),
        ]:
            with self.subTest(file=file, replacement=replacement):
                before = file.read_bytes()
                if replacement is None:
                    file.unlink()
                else:
                    file.write_bytes(replacement)
                write_archive()
                with self.assertRaisesRegex(SystemExit, message):
                    packed(archive, root, revision, root / "rustc")
                reject_extracted(message)
                file.write_bytes(before)
        for extra in (assets / "packages/extra.ttf", assets / "fonts/Extra-LICENSE.txt"):
            materials["write"](extra, b"extra")
            write_archive()
            with self.assertRaisesRegex(SystemExit, "Unexpected bundled font"):
                packed(archive, root, revision, root / "rustc")
            reject_extracted("Unexpected bundled font")
            extra.unlink()
        write_archive()
        missing = root / "app/fonts/Roboto-Regular.ttf"
        missing.unlink()
        with self.assertRaisesRegex(SystemExit, "Invalid pubspec font source"):
            packed(archive, root, revision, root / "rustc")
        reject_extracted("Invalid pubspec font source")
        shutil.copy(assets / "fonts" / missing.name, missing)
        valid_stamp = installed.read_bytes()
        for compiler in (b"rustc /usr/bin/rustc", b"not-rustc /gnu/store/rust/bin/rustc", b"rustc /gnu/store/"):
            installed.write_bytes(valid_stamp.replace(b"rustc /gnu/store/rust/bin/rustc", compiler))
            reject_extracted("Guix store compiler")
        installed.write_bytes(valid_stamp)

        # The target has the correct contents. Both checks must reject the link.
        font = assets / "fonts/NotoColorEmoji.ttf"
        font.unlink()
        font.symlink_to(root / "app/fonts" / font.name)
        write_archive()
        with self.assertRaisesRegex(SystemExit, "Invalid bundle member: .*NotoColorEmoji"):
            packed(archive, root, revision, root / "rustc")
        reject_extracted("linked bundle member")
        font.unlink()
        shutil.copy(root / "app/fonts" / font.name, font)
        write_archive()
        sdk_icons.write_bytes(b"different")
        with self.assertRaisesRegex(SystemExit, "build SDK"):
            packed(archive, root, revision, root / "rustc")
        sdk_icons.write_bytes(b"icons")
        with self.assertRaisesRegex(SystemExit, "revision"):
            packed(archive, root, "0" * 40, root / "rustc")
        (root / "rustc").write_text("#!/bin/sh\necho 'other compiler'\n")
        with self.assertRaisesRegex(SystemExit, "rustc"):
            packed(archive, root, revision, root / "rustc")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(add_help=False)
    parser.add_argument("--guix", default=guix)
    options, tests = parser.parse_known_args()
    guix = options.guix
    unittest.main(argv=[sys.argv[0], *tests])
