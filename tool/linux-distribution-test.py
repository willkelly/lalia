"""Offline release-pair checks with a miniature Git checkout and Guix pack."""

import base64
import gzip
import hashlib
import io
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest


def checksum(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


class Distribution(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.work = Path(temp.name)
        self.repo = self.work / "checkout"
        (self.repo / "tool").mkdir(parents=True)
        self.tool = Path(__file__).with_name("linux-distribution.py")
        shutil.copy(self.tool, self.repo / "tool")
        shutil.copy(self.tool.with_name("linux-materials.py"), self.repo / "tool")
        shutil.copy(self.tool.with_name("linux-worker.py"), self.repo / "tool")
        shutil.copy(self.tool.with_name("linux-notices.py"), self.repo / "tool")
        shutil.copy(self.tool.with_name("linux-stamp.py"), self.repo / "tool")
        shutil.copy(self.tool.with_name("linux-release"), self.repo / "tool")
        for name in ("linux-links.py", "linux-fixed.py", "private-fonts.sha256"):
            shutil.copy(self.tool.with_name(name), self.repo / "tool")
        (self.repo / "doc").mkdir()
        (self.repo / "doc/linux-materials.md").write_text("fixture")
        (self.repo / "tool/linux-upstream.json").write_text("{}")
        self.tools = b"packages: {}\n"
        (self.repo / "tool/flutter-tools.sha256").write_text(
            f"{hashlib.sha256(self.tools).hexdigest()}  flutter/tools.lock\n")
        (self.repo / "LICENSE").write_text("Test terms")
        (self.repo / "tool/SOURCE.txt").write_text("Test source")
        self.root = self.work / "materials"
        self.dav1d = "guix/" + "a" * 32 + "-dav1d-1.5.3"
        self.original = "b" * 32 + "-dav1d-1.5.3-checkout/doc/PATENTS"
        self.write("PATENTS", "dav1d terms")
        pin = f"{checksum(self.root / 'PATENTS')}  {self.original}\n"
        (self.repo / "tool/notice-supplements").mkdir()
        (self.repo / "tool/notice-supplements/dav1d.sha256").write_text(pin)
        self.write(f"notices/{self.dav1d}/PATENTS", "dav1d terms")
        self.write(f"notices/{self.dav1d}/PATENTS.sha256", pin)
        self.pulse = "guix/" + "e" * 32 + "-pulseaudio-17.0"
        self.pulse_original = "f" * 32 + "-pulseaudio-17.0.tar.xz"
        self.pulse_notice = f"notices/{self.pulse}/upstream/pulseaudio-17.0/LICENSE.LGPL.txt"
        self.write(self.pulse_notice, "PulseAudio terms")
        self.write(f"notices/{self.pulse}/LICENSE", "PulseAudio summary")
        pin = ("PulseAudio: review libpulse\n"
               f"{checksum(self.root / self.pulse_notice)}  {self.pulse_original}\n"
               f"{checksum(self.root / self.pulse_notice)}  pulseaudio-17.0/LGPL\n")
        pins = self.repo / "tool/notice-supplements/guix"
        pins.mkdir()
        (pins / "pulseaudio-17.0.sha256").write_text(pin)
        self.write(f"notices/{self.pulse}/upstream.sha256", pin)
        self.library = "guix/" + "g" * 32 + "-library.so"
        self.library_original = "h" * 32 + "-library-checkout/LICENSE"
        self.library_notice = f"notices/{self.library}/upstream/LICENSE.LICENSE.txt"
        self.write(self.library_notice, "Library terms")
        self.credit = f"notices/{self.library}/supplement/credits.txt"
        self.write(self.credit, "Generated data credit")
        (pins / "library.so").mkdir()
        shutil.copyfile(self.root / self.credit, pins / "library.so/credits.txt")
        pin = (f"Library: review terms\ncheckout  {self.library_original.split('/')[0]}\n"
               f"{checksum(self.root / self.library_notice)}  LICENSE\n\nsupplied\n"
               f"{checksum(self.root / self.credit)}  credits.txt\n")
        (pins / "library.so.sha256").write_text(pin)
        self.write(f"notices/{self.library}/upstream.sha256", pin)
        self.channel = "1" * 40
        (self.repo / "channels.scm").write_text(f'(commit "{self.channel}")')
        self.wrapper = "i" * 32 + "-wrapper.c"
        self.extension = "n" * 32 + "-linux-trust.h"
        self.drv = "j" * 32 + "-test.drv"
        self.other = "k" * 32 + "-other-source.tar.gz"
        self.other_drv = "l" * 32 + "-other-source.tar.gz.drv"
        self.ffmpeg = "guix/" + "m" * 32 + "-ffmpeg-8.1.2"
        terms = []
        for name in ("COPYING.LGPLv2.1", "COPYING.LGPLv3", "COPYING.GPLv3"):
            file = f"notices/{self.ffmpeg}/ffmpeg-8.1.2/{name}"
            self.write(file, f"Test terms for {name}")
            terms.append(f"{checksum(self.root / file)}  {name}\n")
        (pins.parent / "linux-licenses.sha256").write_text("".join(terms))
        self.write(f"notices/supplements/{self.pulse}/COPYRIGHT", "PulseAudio credit")
        self.outputs = ["abc-lalia", "test", "test-font", Path(self.dav1d).name,
                        Path(self.pulse).name, Path(self.library).name, Path(self.ffmpeg).name]
        self.plan = {
            "input": ["/gnu/store/" + name for name in
                       (self.drv, self.other_drv, self.wrapper, self.extension, self.library_original.split("/")[0],
                        self.original.split("/")[0])],
            "fixed": {"/gnu/store/" + self.drv: "/gnu/store/" + self.pulse_original,
                      "/gnu/store/" + self.other_drv: "/gnu/store/" + self.other},
            "root": {"/gnu/store/" + name: "/gnu/store/" + self.drv
                     for name in self.outputs + ["original.tar.gz"]},
            "bootstrap": {},
            "licenses": {"/gnu/store/" + name: [] for name in self.outputs + ["original.tar.gz"]},
        }
        self.plan["input"].sort()
        self.write("guix.json", json.dumps(self.plan))
        self.write("notices/guix/relocation/COPYING", "Guix terms")
        self.write("notices/guix/relocation/wrapper.c", "Guix wrapper")
        self.write("notices/guix/relocation/linux-trust.h", "Wrapper extension")
        channel = self.root / "notices/guix/relocation"
        shutil.copy(channel / "linux-trust.h", self.repo / "tool")
        (pins.parent / "guix-channel.sha256").write_text(
            f"{checksum(channel / 'COPYING')}  COPYING\n"
            f"{checksum(channel / 'wrapper.c')}  gnu/packages/aux-files/wrapper.c  {self.wrapper}\n")
        self.write_channel()
        self.write_store()
        packages = {}
        entries = []
        links = {}
        for name in ("library", "generator"):
            digest = hashlib.sha512(name.encode())
            self.write(f"npm/{digest.hexdigest()}.tgz", name)
            path = f"node_modules/{name}"
            pin = dict(version="1.0.0", integrity="sha512-" + base64.b64encode(digest.digest()).decode(),
                       license="MIT")
            packages[path] = dict(pin, resolved=f"https://registry.npmjs.org/{name}/-/{name}-1.0.0.tgz")
            links[f"npm/{digest.hexdigest()}.tgz"] = dict(
                url=packages[path]["resolved"], sha512=digest.hexdigest(), package=f"{name}@1.0.0")
            entries.append(dict(pin, name=name, path=path, files=[path + "/LICENSE"]))
        for project in ("cloudflare", "ux"):
            (self.repo / project).mkdir()
            (self.repo / project / "package-lock.json").write_text(json.dumps(dict(packages=packages)))
        (self.repo / "app").mkdir()
        (self.repo / "app/fonts").mkdir()
        (self.repo / "app/fonts/README.md").write_text("`/gnu/store/test-font`")
        self.write("pub/b-1.0.0.tar.gz", "dart")
        self.write("pub/c-2.0.0.tar.gz", "other")
        hosted = {}
        for name, version in (("b", "1.0.0"), ("c", "2.0.0")):
            archive = self.root / f"pub/{name}-{version}.tar.gz"
            hosted[name] = dict(source="hosted", version=version, description=dict(
                name=name, url="https://pub.dev", sha256=checksum(archive)))
            links[f"pub/{archive.name}"] = dict(url=f"https://pub.dev/api/archives/{archive.name}",
                                                sha256=checksum(archive))
        (self.repo / "app/pubspec.lock").write_text(json.dumps(dict(packages=hosted)))
        self.write("cargo/a-1.0.0.crate", "rust")
        # Only one archive is used on Linux; both versions must resolve.
        records = [dict(name="a", vers="1.0.0", cksum=checksum(self.root / "cargo/a-1.0.0.crate")),
                   dict(name="a", vers="2.0.0", cksum="a" * 64)]
        links["cargo/a-1.0.0.crate"] = dict(url="https://static.crates.io/crates/a/a-1.0.0.crate",
                                           sha256=records[0]["cksum"])
        self.write("registry-links.json", json.dumps(links, sort_keys=True, indent=2) + "\n")
        self.write("cargo/index/1/a", "".join(json.dumps(row) + "\n" for row in records))
        (self.repo / "Cargo.lock").write_text("".join(
            f'[[package]]\nname="a"\nversion="{row["vers"]}"\n'
            'source="registry+https://github.com/rust-lang/crates.io-index"\n'
            f'checksum="{row["cksum"]}"\n' for row in records))
        self.write("notices/cargo-linux.json", json.dumps({
            "archives": ["a-1.0.0.crate"], "index": {"1/a": checksum(self.root / "cargo/index/1/a")}}))
        self.flutter = "flutter/" + "a" * 40 + ".tar.gz"
        self.write(self.flutter, "fixture")
        self.write("flutter/deps.json", json.dumps({"engine/test": dict(
            url="https://flutter.googlesource.com/test", commit="a" * 40, tree="b" * 40)}))
        (self.repo / "tool/flutter-deps.sha256").write_text(
            f"{checksum(self.root / 'flutter/deps.json')}  flutter/deps.json\n")
        # Exercise the streaming snapshot check across multiple reads.
        (self.repo / "asset").write_bytes(hashlib.shake_256(b"fixture").digest(256 * 1024))
        (self.repo / "cloudflare/entry.mjs").write_text("export default {}")
        self.git("init", "-q")
        self.git("add", ".")
        self.git("-c", "user.name=Test", "-c", "user.email=test@example.org",
                 "commit", "-qm", "fixture", "--no-gpg-sign")
        self.commit = self.git("rev-parse", "HEAD")
        self.pack = self.work / "original.tar.gz"
        self.release = self.work / "lalia-linux"
        self.binary = self.work / "lalia-linux.tar.gz"
        self.source = self.work / "lalia-linux-src.tar.gz"
        self.write_pack(self.commit)
        for name in ("BUILD.md", "flutter/flutter.tar.gz",
                     "notices/flutter/version.json", "notices/flutter/NOTICES", "notices/fonts/README.md",
                     "notices/worker/THIRD-PARTY.txt",
                     "notices/supplements/" + "long-" * 20 + "name/LICENSE"):
            self.write(name, "fixture")
        self.write("flutter/sdk.patch", "")
        self.write("notices/LICENSE", "Test terms")
        self.write("notices/SOURCE.txt", "Test source")
        self.write("notices/worker/SOURCE.json", json.dumps({
            "source": self.commit, "missing": [], "packages": entries,
            "modules": {"index.js": ["entry.mjs?raw", "\0virtual:entry"],
                        "assets/lazy.js": ["node_modules/library/index.js"]},
            "generated": {"\0virtual:entry": "node_modules/generator",
                          "\0virtual:cloudflare/export-types": "node_modules/generator"},
            "lockSHA256": checksum(self.repo / "cloudflare/package-lock.json"),
        }))
        self.git("archive", "--format=tar.gz", "-o", self.root / "lalia.tar.gz", "HEAD")
        self.reviews = {name: dict(inputs="a" * 64, issue="Check", resolution="Reviewed")
                        for name in ("flutter", "fonts", "guix/relocation", "worker",
                                     self.dav1d, self.pulse, self.library)}
        self.write("notices/REVIEW.json", json.dumps(self.reviews))
        self.inventory()

    def git(self, *args):
        return subprocess.check_output(["git", *args], cwd=self.repo, text=True).strip()

    def write(self, name, text):
        file = self.root / name
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text)

    def write_channel(self, *, commit=None, omit=False):
        with tarfile.open(self.root / "guix.tar.gz", "w:gz", pax_headers={"comment": commit or self.channel}) as tar:
            channel = self.root / "notices/guix/relocation"
            tar.add(channel / "COPYING", arcname="COPYING")
            if not omit:
                tar.add(channel / "wrapper.c", arcname="gnu/packages/aux-files/wrapper.c")

    def write_store(self, *, omit=None, extra=None, change=None):
        with tarfile.open(self.root / "store.tar", "w") as tar:
            sources = {self.pulse_original: self.pulse_notice, self.library_original: self.library_notice,
                        self.extension: "notices/guix/relocation/linux-trust.h",
                        self.wrapper: "notices/guix/relocation/wrapper.c", self.drv: "PATENTS",
                        self.other_drv: "PATENTS", self.other: "PATENTS"}
            for path in (self.library_original, self.original):
                directory = tarfile.TarInfo(path.split("/")[0])
                directory.type = tarfile.DIRTYPE
                tar.addfile(directory)
            for name in ["PATENTS", self.original, *sources] + ([extra] if extra else []):
                if name != omit:
                    original = sources.get(name, "PATENTS")
                    tar.add(self.root / ("BUILD.md" if name == change else original), arcname=name)

    def write_pack(self, stamp, *, missing=None, duplicate=None, changed=None, docs=(), tools=(),
                   compiler="test compiler"):
        with tarfile.open(self.pack, "w:gz") as tar:
            link = tarfile.TarInfo("./bin")
            link.type = tarfile.SYMTYPE
            link.linkname = "gnu/store/abc-lalia/bin"
            tar.addfile(link)
            for output in (self.dav1d, self.pulse, self.library, self.ffmpeg):
                tar.addfile(tarfile.TarInfo("./gnu/store/" + Path(output).name + "/payload"))
            for tool in tools:
                tar.addfile(tool)
            for name in self.outputs:
                if "-crypto3-" in name:
                    for relative in ("lib/libcrypto.so.3", "share/doc/openssl/LICENSE.txt"):
                        file = tarfile.TarInfo(f"./gnu/store/{name}/{relative}")
                        file.size = 4
                        tar.addfile(file, io.BytesIO(b"test"))
            for name in docs:
                member = tarfile.TarInfo("./gnu/store/" + Path(self.library).name + "/" + name)
                member.size = len(name)
                tar.addfile(member, io.BytesIO(name.encode()))

            for directory in ("", "lib", "data", "data/flutter_assets"):
                member = tarfile.TarInfo("./gnu/store/abc-lalia/bin/" + directory)
                member.type = tarfile.DIRTYPE
                member.mode = 0o555
                tar.addfile(member)

            def add(name, data):
                member = tarfile.TarInfo("./gnu/store/abc-lalia/bin/" + name)
                member.mode = 0o444 if "/" in name else 0o555
                member.size = len(data)
                member.mtime = 123
                tar.addfile(member, io.BytesIO(data))

            add("data/flutter_assets/asset", b"asset")
            record = f"revision {stamp}\nrustc /gnu/store/test/bin/rustc\n{compiler}\nsha256\n"
            for name in sorted(("lalia", "lalia-core", "lalia-peer", "lib/libapp.so",
                                "lib/libflutter_linux_gtk.so", "lib/plugin.so", "data/icudtl.dat")):
                if name == missing:
                    continue
                data = f"test executable: {name}".encode()
                record += f"{hashlib.sha256(data).hexdigest()}  {name}\n"
                add(name, b"changed" if name == changed else data)
                if name == duplicate:
                    add(name, data)
            record += "checks mesa-cache signed-text safe-vectors general-vectors removal-vectors history roster folder-pages network-governance network-peers network-sync reaction-courier holder-upgrade block-import named-notes sqlcipher member-relay paired upgrade ui-properties bombadil voice voice-apm voice-opus voice-pulse native-stage playback\n"
            add("data/lalia-build.txt", record.encode())
            self.write("notices/lalia-build.txt", record)
        self.write("notices/THIRD-PARTY.txt",
                   f"Lalia Linux {self.commit}\n{checksum(self.pack)}  {self.pack.name}\n"
                   f"{runpy.run_path(self.repo / 'tool/linux-notices.py')['CREDITS']}\n"
                   f"cargo/a-1.0.0.crate  MIT\n"
                   f"{checksum(self.root / 'notices/cargo-linux.json')}  cargo-linux.json\n"
                   + "".join(f"guix/{name}  {self.drv}  Guix hint: unknown\n" for name in self.outputs))

    def inventory(self):
        manifest = self.root / "SHA256SUMS"
        manifest.write_text("".join(f"{checksum(path)}  {path.relative_to(self.root)}\n"
                                    for path in sorted(self.root.rglob("*"))
                                    if path.is_file() and path != manifest))

    def invoke(self, *args, error=None, public=False):
        # Full-collection mutation tests exercise the internal builder gate.
        if args[0] in ("make", "verify") and not public:
            args = (*args, "--internal")
        result = subprocess.run([sys.executable, "tool/" + self.tool.name, *args], cwd=self.repo,
                                capture_output=True, text=True)
        if error:
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(error, result.stderr)
        else:
            self.assertEqual(result.returncode, 0, result.stderr)
        return result.stdout

    def make(self, error=None):
        output = self.invoke("make", self.pack, self.root, self.release, error=error)
        if error:
            self.assertFalse(self.source.exists() or self.binary.exists())
        return output

    def test_round_trip_reproducible_and_preserves_guix_bytes(self):
        original = self.pack.read_bytes()
        hashes = self.make()
        self.assertEqual(self.invoke("verify", self.binary), hashes)
        # No filename or timestamp, normal compression, OS unknown.
        self.assertEqual(self.binary.read_bytes()[:10], bytes.fromhex("1f8b08000000000000ff"))
        self.assertIn(gzip.decompress(original), gzip.decompress(self.binary.read_bytes()))
        self.assertEqual(self.pack.read_bytes(), original)
        with tarfile.open(self.source) as src, tarfile.open(self.binary) as binary:
            self.assertEqual(binary.extractfile("SOURCE.sha256").read().decode(),
                             f"{checksum(self.source)}  {self.source.name}\n")
            for path in self.root.rglob("*"):
                if path.is_file():
                    name = str(path.relative_to(self.root))
                    self.assertEqual(src.extractfile("materials/" + name).read(), path.read_bytes())
                    if name.startswith("notices/"):
                        self.assertEqual(binary.extractfile(name).read(), path.read_bytes())
        self.source.unlink()
        self.binary.unlink()
        os.utime(self.root / "store.tar", (42, 42))
        (self.root / "store.tar").chmod(0o600)
        self.assertEqual(self.make(), hashes)

    def test_in_app_library_notices_are_links_to_the_reviewed_files(self):
        self.make()
        name = f"notices/supplements/{self.pulse}/COPYRIGHT"
        link = "gnu/store/abc-lalia/share/" + name
        with tarfile.open(self.binary) as tar:
            self.assertTrue(tar.getmember(link).islnk())
            self.assertEqual(tar.extractfile(link).read(), b"PulseAudio credit")
        with tarfile.open(self.binary) as src, tarfile.open(self.work / "bad", "w:gz") as dst:
            for member in src:
                if member.name == link:
                    member.linkname = "notices/LICENSE"
                dst.addfile(member, src.extractfile(member) if member.isfile() else None)
        (self.work / "bad").replace(self.binary)
        self.invoke("verify", self.binary, error="Wrong in-app notice link")

    def test_lgpl_requires_the_incorporated_gpl_text(self):
        self.write(f"notices/{self.ffmpeg}/ffmpeg-8.1.2/COPYING.GPLv3", "Other terms")
        self.inventory()
        self.make("Missing or wrong Linux license: COPYING.GPLv3")

    def test_recipient_omits_tools_but_keeps_libraries_data_and_notices(self):
        def store(output):
            return "./gnu/store/" + "m" * 32 + "-" + output + "/"

        ffmpeg = store("ffmpeg-8.1.2")
        pci = store("pciutils-3.13.0")
        readline = store("readline-8.2.13")
        udev = store("eudev-3.2.14")
        kmod = store("kmod-29")
        llvm = store("llvm-for-mesa-22.1.8")
        headers = store("vulkan-headers-1.4.357.0")
        loader = store("vulkan-loader-1.4.357.0")
        mesa = store("mesa-26.2.6")
        library = store("library-5.6.7")
        for output in (pci, readline, udev, kmod, llvm, headers, loader, mesa, library):
            item = output[1:-1]
            self.outputs.append(Path(item).name)
            self.plan["root"][item] = "/gnu/store/" + self.drv
            self.plan["licenses"][item] = []
        self.write("guix.json", json.dumps(self.plan))
        removed = [ffmpeg + "bin/ffmpeg", pci + "sbin/setpci", pci + "lib/libpci.so.3",
                   readline + "lib/libhistory.a", readline + "include/readline/readline.h",
                   readline + "share/readline/rltest.c", udev + "sbin/udevd", udev + "bin/udevadm",
                   udev + "lib/udev/rules.d/64-btrfs.rules", udev + "lib/udev/hwdb.d/20-pci-vendor-model.hwdb",
                   kmod + "bin/kmod", kmod + "lib/libkmod.so.2", llvm + "include/llvm/IR/Module.h",
                   llvm + "lib/cmake/llvm/LLVMConfig.cmake", headers + "include/vulkan/vulkan.hpp",
                   headers + "share/vulkan/registry/vk.xml", loader + "lib/pkgconfig/vulkan.pc",
                   library + "lib/libexample.a", library + "lib/libexample.la", library + "include/api.h",
                   library + "lib/gcc/target/version/plugin/include/tree.h", library + "share/pkgconfig/test.pc",
                   library + "share/aclocal/test.m4", library + "share/gir-1.0/Test.gir",
                   library + "lib/girepository-1.0/Test.typelib"]
        kept = [ffmpeg + "lib/libavcodec.so", ffmpeg + "libexec/helper", pci + "share/hwdata/pci.ids.gz",
                udev + "lib/libudev.so.1", udev + "share/doc/eudev/COPYING", kmod + "share/doc/kmod/COPYING",
                readline + "share/doc/readline/COPYING", "./gnu/store/test/bin/ffmpeg",
                llvm + "include/llvm/Support/LICENSE.TXT", llvm + "lib/libLLVM.so.22.1",
                headers + "share/doc/vulkan-headers-1.4.357.0/LICENSE.md", loader + "lib/libvulkan.so.1",
                mesa + "share/vulkan/icd.d/radeon_icd.json", mesa + "share/vulkan/implicit_layer.d/device.json",
                library + "lib/libexample.so.1", library + "lib/plugins/module.la", library + "share/icons/test.a",
                library + "lib/girepository-1.0/COPYING", "./gnu/store/test/include/api.h"]
        tools = [tarfile.TarInfo(name) for name in removed + kept]
        self.write_pack(self.commit, tools=tools)
        self.inventory()
        self.make()
        self.invoke("check-rebuild", self.pack, self.binary)
        with tarfile.open(self.binary) as tar:
            self.assertTrue(set(kept) <= set(tar.getnames()))
            self.assertFalse(set(removed) & set(tar.getnames()))
        self.source.unlink()
        self.binary.unlink()
        link = tarfile.TarInfo(ffmpeg + "libexec/alias")
        link.type = tarfile.SYMTYPE
        link.linkname = "../bin/ffmpeg"
        self.write_pack(self.commit, tools=[*tools, link])
        self.inventory()
        self.make("Link to omitted runtime file")

    def test_development_filter_refuses_elf_and_referenced_inputs(self):
        copy = runpy.run_path(self.tool)["copy_runtime"]
        root = "./gnu/store/" + "m" * 32 + "-library-1.2/"
        member = tarfile.TarInfo(root + "lib/library.a")
        member.size = 4
        with tarfile.open(self.pack, "w:gz") as tar:
            tar.addfile(member, io.BytesIO(b"\x7fELF"))
        with self.assertRaisesRegex(SystemExit, "ELF in development files"):
            copy(self.pack, io.BytesIO())
        link = tarfile.TarInfo(root + "lib/alias.so")
        link.type = tarfile.SYMTYPE
        link.linkname = "library.a"
        with tarfile.open(self.pack, "w:gz") as tar:
            tar.addfile(member, io.BytesIO(b"data"))
            tar.addfile(link)
        with self.assertRaisesRegex(SystemExit, "Link to omitted runtime file"):
            copy(self.pack, io.BytesIO())

    def test_recipient_repeats_manual_filter_from_the_published_source(self):
        removed = ("share/info/library.info.gz", "share/man/man1/library.1.zst",
                   "share/doc/lib/manual.pdf", "share/doc/lib/" + "long-" * 30 + "index.html",
                   "share/doc/lib/font.woff2")
        retained = ("share/doc/lib/COPYINGv3", "share/doc/lib/LICENSE.md", "share/doc/lib/MIT.txt",
                    "share/doc/lib/README.ijg", "share/doc/lib/AUTHORS.md", "share/icons/example.svg",
                    "lib/share/info/library.info.gz")
        self.write_pack(self.commit, docs=(*removed, *retained))
        self.inventory()
        hashes = self.make()
        base = "./gnu/store/" + Path(self.library).name + "/"
        with tarfile.open(self.pack) as original, tarfile.open(self.binary) as binary:
            for name in removed:
                self.assertIn(base + name, original.getnames())
                self.assertNotIn(base + name, binary.getnames())
            for name in retained:
                self.assertEqual(binary.extractfile(base + name).read(), name.encode())
        with tarfile.open(self.source) as src:
            with tarfile.open(fileobj=src.extractfile("materials/lalia.tar.gz")) as project:
                tool = self.work / self.tool.name
                tool.write_bytes(project.extractfile("tool/" + tool.name).read())
        args = [sys.executable, tool, "check-rebuild", self.pack, self.binary]
        result = subprocess.check_output(args, cwd=self.work, text=True)
        self.assertEqual(result.splitlines(), hashes.splitlines()[:1])
        extra = tarfile.TarInfo(base + removed[0])
        self.binary.write_bytes(gzip.compress(extra.tobuf() + gzip.decompress(self.binary.read_bytes())))
        self.invoke("verify", self.binary, error="Unexpected runtime manual")
        self.invoke("check-rebuild", self.pack, self.binary, error="Reassembled binary differs")
        self.pack.write_bytes(b"changed")
        self.invoke("check-rebuild", self.pack, self.binary, error="Wrong Guix pack")

    def test_reproduce_compares_the_whole_git_free_bundle_before_packing(self):
        compiler = ("rustc 1.98.1 (48a229cea 2026-09-01) (built from a source tarball)\n"
                    "binary: rustc\ncommit-hash: " + "a" * 40 + "\ncommit-date: 2026-09-01\n"
                    "host: x86_64-unknown-linux-gnu\nrelease: 1.98.1\nLLVM version: 21.1.8")
        self.write_pack(self.commit, compiler=compiler)
        self.inventory()
        sums = self.make()
        with tarfile.open(self.pack) as tar:
            tar.extractall(self.work / "original", filter="data")
        bundle = self.work / "original/gnu/store/abc-lalia/bin"
        asset = bundle / "data/flutter_assets/asset"
        record = bundle / "data/lalia-build.txt"
        published = record.read_bytes()
        plain = published.replace(self.commit.encode(), b"unverified").partition(b"\nchecks ")[0] + b"\nchecks none\n"
        record.write_bytes(plain)
        # Run the published script outside Git. The Guix stand-in must
        # only ever see an exact copy with the original publisher record.
        project = self.work / "export"
        with tarfile.open(self.root / "lalia.tar.gz") as tar:
            tar.extractall(project, filter="data")
        guix = self.work / "guix"
        guix.write_text(f"""#!{sys.executable}
import os, sys
from pathlib import Path
staged = Path(os.environ['LALIA_BUNDLE'])
assert staged != Path({str(bundle)!r})
assert (staged / 'data/lalia-build.txt').read_bytes() == {published!r}
assert (staged / 'data/flutter_assets/asset').read_bytes() == b'asset'
assert sys.argv[1:] == ['time-machine','-C','channels.scm','--','build','-f','tool/linux-pack.scm']
print({str(self.pack)!r})
""")
        guix.chmod(0o755)

        def reproduce(error=None):
            result = subprocess.run([sys.executable, "tool/linux-distribution.py", "reproduce",
                                     bundle, self.binary, "--guix", guix],
                                    cwd=project, text=True, capture_output=True)
            if error:
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(error, result.stderr)
            else:
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(result.stdout, "Reproduced the published build:\n" + sums.splitlines()[0] + "\n")

        reproduce()
        self.assertEqual(record.read_bytes(), plain)
        record.write_bytes(published)
        reproduce("Expected the matching Git-free release build")
        asset.write_text("other")
        reproduce("Changed bundle file")
        record.write_bytes(plain)
        asset.chmod(0o755)
        reproduce("Wrong bundle type or mode")
        asset.unlink()
        reproduce("Missing, duplicate or invalid bundle member")
        asset.symlink_to(record)
        reproduce("Missing, duplicate or invalid bundle member")
        asset.unlink()
        asset.write_bytes(b"asset")
        extra = bundle / "data/extra"
        extra.mkdir()
        reproduce("Unpublished bundle paths")
        extra.rmdir()
        self.binary.unlink()
        self.source.unlink()
        self.write_pack(self.commit, compiler=compiler + "\nbuild time: 12:34")
        self.inventory()
        self.make()
        reproduce("Unexpected compiler metadata")

    def test_registry_links_cannot_be_dropped_or_retargeted_by_reinventory(self):
        self.make()
        table = self.root / "registry-links.json"
        original = table.read_bytes()
        for kind in ("npm", "pub", "cargo"):
            links = json.loads(original)
            key = next(name for name in links if name.startswith(kind + "/"))
            if kind == "npm":
                del links[key]
            elif kind == "pub":
                links[key]["url"] = "https://example.org/wrong"
            else:
                links[key]["sha256"] = "0" * 64
            self.write(table.name, json.dumps(links, sort_keys=True, indent=2) + "\n")
            self.rebind_source()
            self.invoke("verify", self.binary, error="Registry links differ from locked sources")

    def test_flutter_sources_must_match_the_pinned_tree_index(self):
        self.make()
        (self.root / self.flutter).unlink()
        self.rebind_source()
        self.invoke("verify", self.binary, error="Flutter archives differ")
        self.write("flutter/deps.json", "{}")
        self.rebind_source()
        self.invoke("verify", self.binary, error="Flutter sources differ")

    def test_companion_must_match_even_with_identical_notices(self):
        self.make()
        binary = self.binary.read_bytes()
        self.source.unlink()
        self.invoke("verify", self.binary, error="Missing")
        self.binary.unlink()
        self.write("BUILD.md", "different")
        self.inventory()
        self.make()
        self.binary.write_bytes(binary)
        self.invoke("verify", self.binary, error="Wrong source companion")

    def test_changed_binary_notices_and_truncated_archive(self):
        self.make()
        binary = self.binary.read_bytes()
        changed = gzip.decompress(binary).replace(b"Test terms", b"Other text")
        self.binary.write_bytes(gzip.compress(changed))
        self.invoke("verify", self.binary, error="changed notice")
        self.binary.write_bytes(binary[:-4])
        self.invoke("verify", self.binary, error="end-of-stream")

    def test_release_rechecks_tested_binaries(self):
        self.make()
        original = gzip.decompress(self.binary.read_bytes())
        for name in ("lalia", "lalia-peer", "lalia-core", "lib/libapp.so", "lib/plugin.so"):
            with self.subTest(binary=name):
                old = f"test executable: {name}".encode() + b"\0"
                changed = original.replace(old, b"X" + old[1:])
                self.binary.write_bytes(gzip.compress(changed))
                self.invoke("verify", self.binary, error="SHA-256")

    def test_rewritten_stamp_must_match_collection(self):
        self.make()
        original = gzip.decompress(self.binary.read_bytes())
        old = b"test executable: lalia-peer"
        new = b"fake executable: lalia-peer"
        # Update the embedded stamp, leaving the earlier collected copy intact.
        prefix, digest, suffix = original.replace(old, new).rpartition(hashlib.sha256(old).hexdigest().encode())
        self.assertTrue(digest)
        self.binary.write_bytes(gzip.compress(prefix + hashlib.sha256(new).hexdigest().encode() + suffix))
        self.invoke("verify", self.binary, error="Build stamp differs from collection")

    def test_matching_pack_index_does_not_replace_release_evidence(self):
        for mutation, message in [
            (dict(missing="lib/libapp.so"), "Missing release binaries"),
            (dict(duplicate="lalia-peer"), "Invalid bundle member"),
            (dict(changed="lalia-core"), "SHA-256"),
        ]:
            with self.subTest(mutation=mutation):
                self.write_pack(self.commit, **mutation)
                self.inventory()
                self.make(message)

    def test_no_clobber(self):
        self.binary.write_bytes(b"existing")
        self.invoke("make", self.pack, self.root, self.release, error="already exists")
        self.assertEqual(self.binary.read_bytes(), b"existing")
        self.assertFalse(self.source.exists())

    def test_extra_changed_linked_and_missing_materials(self):
        self.write(".private", "secret")
        self.make("SHA256SUMS")
        (self.root / ".private").unlink()
        self.write("BUILD.md", "changed")
        self.make("SHA256SUMS")
        (self.root / "store.tar").unlink()
        (self.root / "store.tar").symlink_to(self.pack)
        self.make("symlink")
        (self.root / "store.tar").unlink()
        self.inventory()
        self.make("store.tar")

    def test_require_completed_review_and_worker_notices(self):
        self.reviews["fonts"]["resolution"] = " "
        self.write("notices/REVIEW.json", json.dumps(self.reviews))
        self.inventory()
        self.make("Unresolved review")
        (self.root / "notices/worker/THIRD-PARTY.txt").unlink()
        self.inventory()
        self.make("worker/THIRD-PARTY.txt")

    def rebind_source(self):
        # Bind the binary to an internally consistent but wrong companion.
        old = checksum(self.source)
        self.inventory()
        with tarfile.open(self.source, "w:gz") as tar:
            for path in sorted(self.root.rglob("*")):
                if path.is_file():
                    tar.add(path, arcname=path.relative_to(self.work))
        binary = gzip.decompress(self.binary.read_bytes()).replace(old.encode(), checksum(self.source).encode())
        self.binary.write_bytes(gzip.compress(binary))

    def test_missing_or_wrong_license_even_if_inventoried(self):
        self.make()
        (self.root / "notices/LICENSE").unlink()
        self.rebind_source()
        self.invoke("verify", self.binary, error="Incomplete notices")
        self.write("notices/LICENSE", "Different terms")
        self.rebind_source()
        self.invoke("verify", self.binary, error="Wrong license")
        self.binary.unlink()
        self.source.unlink()
        self.make("Wrong license")

    def test_dav1d_placement_even_if_reinventoried(self):
        self.make()
        for mutation in (dict(omit="PATENTS"), dict(omit=self.original), dict(extra="PATENTS"),
                         dict(change="PATENTS"), dict(change=self.original)):
            with self.subTest(mutation=mutation):
                self.write_store(**mutation)
                self.rebind_source()
                self.invoke("verify", self.binary, error="dav1d license in store.tar")
        self.write_store(extra=self.original.replace("/doc/", "/"))
        self.rebind_source()
        self.invoke("verify", self.binary, error="inside the fixed dav1d checkout")
        self.write_store()
        for name in ("PATENTS", f"notices/{self.dav1d}/PATENTS", f"notices/{self.dav1d}/PATENTS.sha256"):
            with self.subTest(name=name):
                path = self.root / name
                before = path.read_bytes()
                path.write_bytes(b"other component")
                self.rebind_source()
                error = "materials/PATENTS" if name == "PATENTS" else "dav1d notice"
                self.invoke("verify", self.binary, error=error)
                path.write_bytes(before)

    def test_cipher_runtime_only_has_crypto_and_licence(self):
        crypto = "q" * 32 + "-crypto3-3.5.9"
        cipher = "r" * 32 + "-sqlcipher-4.22.0"
        for output in (crypto, cipher):
            self.outputs.append(output)
            self.plan["root"]["/gnu/store/" + output] = "/gnu/store/" + self.drv
            self.plan["licenses"]["/gnu/store/" + output] = []
        self.write("guix.json", json.dumps(self.plan))
        self.write_pack(self.commit, tools=[tarfile.TarInfo(f"./gnu/store/{cipher}/lib/libsqlcipher.so.4")])
        self.inventory()
        self.make()
        self.invoke("verify", self.binary)
        binary = gzip.decompress(self.binary.read_bytes())
        for name in ("bin/openssl", "lib/libssl.so.3", "lib/engines-3/afalg.so",
                     "lib/ossl-modules/legacy.so", "lib/libcrypto.so.3"):
            with self.subTest(name=name):
                extra = tarfile.TarInfo(f"./gnu/store/{crypto}/{name}")
                extra.size = 1
                self.binary.write_bytes(gzip.compress(extra.tobuf() + bytes(512) + binary))
                self.invoke("verify", self.binary, error="Unexpected libcrypto file")

    def test_reject_unlisted_runtime_dependencies(self):
        self.make()
        binary = gzip.decompress(self.binary.read_bytes())
        for package in ("cups-2.4.14", "gnome-backgrounds-49.0", "adwaita-icon-theme-49.0",
                        "hicolor-icon-theme-0.18", "kexec-tools-2.0.31", "cdparanoia-10.2",
                        "avahi-0.8", "bluez-5.79", "sbc-2.2", "tdb-1.4.12", "mesa-26.2.6-bin",
                        "libcloudproviders-minimal-0.3.6", "icu4c-73.1", "gnutls-3.8.13", "srt-1.4.4",
                        "nettle-3.10.2", "p11-kit-0.26.2", "libtasn1-4.21.0", "libidn2-2.3.8",
                        "libunistring-1.3", "gmp-6.3.0", "openssl-3.5.9", "nss-certs-3.112.5",
                        "libcaca-0.99.beta19", "libgme-0.6.5", "libwebp-1.3.2", "openal-1.23.1", "sdl2-2.30.8",
                        "elogind-257.14", "libgc-8.2.8", "python-minimal-3.12.15",
                         "gcc-14.3.0", "rust-1.98.1", "googletest-1.17.0"):
            with self.subTest(package=package):
                extra = tarfile.TarInfo("./gnu/store/" + "c" * 32 + "-" + package + "/extra")
                self.binary.write_bytes(gzip.compress(extra.tobuf() + binary))
                self.invoke("verify", self.binary, error="Unexpected CUPS" if package.startswith("cups-")
                            else "Unexpected Linux runtime dependency")

    def test_reject_private_fonts_in_binary_and_source_plan(self):
        self.make()
        binary = gzip.decompress(self.binary.read_bytes())
        for path in ("abc-lalia/bin/data/flutter_assets/private-fonts/test.otf",
                     "c" * 32 + "-font-triplicate-1/extra"):
            extra = tarfile.TarInfo("./gnu/store/" + path)
            self.binary.write_bytes(gzip.compress(extra.tobuf() + binary))
            self.invoke("verify", self.binary, error="Private font")
        self.binary.write_bytes(gzip.compress(binary))
        self.plan["root"]["/gnu/store/" + "c" * 32 + "-font-mbtype"] = "/gnu/store/" + self.drv
        self.write("guix.json", json.dumps(self.plan))
        self.rebind_source()
        self.invoke("verify", self.binary, error="Private font")

    def test_credits_must_survive_reinventory(self):
        index = self.root / "notices/THIRD-PARTY.txt"
        original = index.read_text()
        for credit in ("University of California, Berkeley", "© 2024 The FreeType Project", "Independent JPEG Group",
                       "Michael Hipp and others", "LAME MP3 encoder", "www.mp3dev.org", "Henry Spencer", "Unicode, Inc.",
                       "tool/mesa-no-vpe.patch", "tool/linux-trust.h", "talloc and lib/replace", "ul_default_shell",
                       "libc.a", "libtalloc.a", "guix-links.json", "Relinking static executables"):
            with self.subTest(credit=credit):
                index.write_text(original.replace(credit, "omitted"))
                self.inventory()
                self.make("Missing Linux credits")

    def test_reject_cups_in_index(self):
        self.make()
        cups = "c" * 32 + "-cups-2.4.14"
        with (self.root / "notices/THIRD-PARTY.txt").open("a") as index:
            index.write(f"guix/{cups}  cups.drv  Guix hint: Apache-2.0\n")
        self.rebind_source()
        self.invoke("verify", self.binary, error="Unexpected CUPS")

    def test_match_channel_notices_and_actual_wrapper_input(self):
        self.make()
        self.write_channel(commit="2" * 40)
        self.rebind_source()
        self.invoke("verify", self.binary, error="Wrong Guix source revision")
        self.write_channel(omit=True)
        self.rebind_source()
        self.invoke("verify", self.binary, error="Missing Guix channel sources")
        self.write_channel()
        self.write_store(change=self.wrapper)
        self.rebind_source()
        self.invoke("verify", self.binary, error="Invalid Guix relocation input")
        self.write_store(change=self.extension)
        self.rebind_source()
        self.invoke("verify", self.binary, error="Invalid Lalia relocation input")
        self.write_store()
        self.write("notices/guix/relocation/linux-trust.h", "different")
        self.rebind_source()
        self.invoke("verify", self.binary, error="wrong Lalia relocation extension")
        self.write("notices/guix/relocation/linux-trust.h", "Wrapper extension")
        self.write("notices/guix/relocation/wrapper.c", "other")
        self.rebind_source()
        self.invoke("verify", self.binary, error="wrong Guix channel notice")
        self.write_channel()
        self.rebind_source()
        self.invoke("verify", self.binary, error="Wrong Guix channel source")

    def test_match_guix_sources_to_pack_and_index(self):
        self.make()
        binary = gzip.decompress(self.binary.read_bytes())
        extra = tarfile.TarInfo("./gnu/store/unlisted/lib/extra.so")
        self.binary.write_bytes(gzip.compress(extra.tobuf() + binary))
        self.invoke("verify", self.binary, error="Guix source roots differ")
        self.binary.write_bytes(gzip.compress(binary))
        plan = json.loads((self.root / "guix.json").read_text())
        del plan["root"]["/gnu/store/test-font"]
        self.write("guix.json", json.dumps(plan))
        self.rebind_source()
        self.invoke("verify", self.binary, error="Guix output inventory differs")

    def test_check_store_against_unrelated_build_inputs_too(self):
        self.make()
        for name in (self.drv, self.other):
            self.write_store(omit=name)
            self.rebind_source()
            self.invoke("verify", self.binary, error="Missing Guix sources in store.tar")
        self.write_store(extra="unlisted.tar.gz")
        self.rebind_source()
        self.invoke("verify", self.binary, error="Unexpected Guix source")
        self.write_store(extra=self.drv)
        self.rebind_source()
        self.invoke("verify", self.binary, error="Duplicate or invalid Guix source")

    def test_pulse_summary_cannot_replace_full_terms_or_source(self):
        self.make()
        self.write_store(omit=self.pulse_original)
        self.rebind_source()
        self.invoke("verify", self.binary, error="PulseAudio source in store.tar")
        self.write_store()
        self.write(self.pulse_notice, "PulseAudio summary")
        self.rebind_source()
        self.invoke("verify", self.binary, error="PulseAudio notice")

    def test_reinventory_cannot_drop_generated_data_credit(self):
        self.make()
        (self.root / self.credit).unlink()
        self.rebind_source()
        self.invoke("verify", self.binary, error="Library notice: supplement/credits.txt")

    def test_checkout_notice_requires_both_original_and_review(self):
        self.make()
        self.write_store(change=self.library_original)
        self.rebind_source()
        self.invoke("verify", self.binary, error="Library source in store.tar")
        self.write_store()
        del self.reviews[self.library]
        self.write("notices/REVIEW.json", json.dumps(self.reviews))
        self.rebind_source()
        self.invoke("verify", self.binary, error="single Library output")

    def test_exact_worker_archives_even_if_reinventoried(self):
        self.make()
        package = next((self.root / "npm").iterdir())
        package.write_text("wrong")
        self.rebind_source()
        self.invoke("verify", self.binary, error="Wrong npm digest")
        package.unlink()
        self.rebind_source()
        self.invoke("verify", self.binary, error="npm sources differ")
        self.source.unlink()
        self.binary.unlink()
        self.make("npm sources differ")
        (self.root / "notices/worker/SOURCE.json").unlink()
        self.inventory()
        self.make("worker/SOURCE.json")

    def test_reject_extra_tool_or_missing_lockfile(self):
        self.write("npm/tool.tgz", "tool")
        self.inventory()
        self.make("npm sources differ")
        (self.root / "npm/tool.tgz").unlink()
        self.git("archive", "--format=tar.gz", "-o", self.root / "lalia.tar.gz", "HEAD", "--", "cloudflare")
        self.inventory()
        self.make("Missing Lalia sources")

    def test_require_all_sources_even_with_matching_commit_and_locks(self):
        self.make()
        archive = self.root / "lalia.tar.gz"
        self.git("archive", "--format=tar.gz", "-o", archive, "HEAD", "--", ".", ":(exclude)asset")
        self.rebind_source()
        self.invoke("verify", self.binary, error="Missing Lalia sources: ['asset']")
        self.git("archive", "--format=tar.gz", "-o", archive, "HEAD")
        data = gzip.decompress(archive.read_bytes())
        archive.write_bytes(gzip.compress(data.replace(b"export default {}", b"export default 42")))
        self.rebind_source()
        self.invoke("verify", self.binary, error="Wrong Lalia source: cloudflare/entry.mjs")

    def test_reject_reinventoried_crate_index_or_foreign_source(self):
        self.make()
        for name in ("cargo/a-1.0.0.crate", "cargo/index/1/a", "cargo/other-target.crate"):
            with self.subTest(name=name):
                path = self.root / name
                original = path.read_bytes() if path.exists() else None
                self.write(name, "changed")
                self.rebind_source()
                self.invoke("verify", self.binary, error="Cargo sources differ")
                if original is not None:
                    path.write_bytes(original)
                else:
                    path.unlink()
        self.write("notices/cargo-linux.json", json.dumps({"archives": [], "index": {}}))
        self.rebind_source()
        self.invoke("verify", self.binary, error="Linux registry differs from third-party notices")

    def test_pub_sources_must_match_the_entire_lock(self):
        self.make()
        archive = self.root / "pub/b-1.0.0.tar.gz"
        for data in ("wrong bytes", None):
            if data is None:
                archive.unlink()
            else:
                archive.write_text(data)
            self.rebind_source()
            self.invoke("verify", self.binary, error="pub sources differ")

    def test_cargo_index_cannot_drop_another_target_even_with_new_hashes(self):
        index = self.root / "cargo/index/1/a"
        manifest = self.root / "notices/cargo-linux.json"
        catalog = self.root / "notices/THIRD-PARTY.txt"
        old = checksum(manifest)
        index.write_text(index.read_text().splitlines()[0] + "\n")
        linux = json.loads(manifest.read_bytes())
        linux["index"]["1/a"] = checksum(index)
        manifest.write_text(json.dumps(linux))
        catalog.write_text(catalog.read_text().replace(old, checksum(manifest)))
        self.inventory()
        self.make("Cargo index differs from Cargo.lock")

    def test_worker_modules_require_each_package_even_if_its_archive_is_also_removed(self):
        self.make()
        source = self.root / "notices/worker/SOURCE.json"
        manifest = json.loads(source.read_bytes())
        for entry in manifest["packages"]:
            with self.subTest(omit=entry["path"]):
                digest = base64.b64decode(entry["integrity"][7:]).hex()
                archive = self.root / f"npm/{digest}.tgz"
                data = archive.read_bytes()
                archive.unlink()
                source.write_text(json.dumps(dict(manifest, packages=[
                    p for p in manifest["packages"] if p != entry])))
                self.rebind_source()
                self.invoke("verify", self.binary, error="Worker npm paths")
                archive.write_bytes(data)
        for change, error in [
            (dict(generated={}), "generator"),
            (dict(generated={**manifest["generated"], "\0virtual:extra": "node_modules/library"}), "generator"),
            (dict(modules={**manifest["modules"], "other.js": ["unknown.mjs"]}), "Unknown Worker"),
        ]:
            source.write_text(json.dumps(dict(manifest, **change)))
            self.rebind_source()
            self.invoke("verify", self.binary, error=error)

    def test_wrong_git_snapshot_even_with_matching_checksums(self):
        self.make()
        other = self.git("-c", "user.name=Test", "-c", "user.email=test@example.org",
                         "commit-tree", "HEAD^{tree}", "-m", "other commit")
        self.git("archive", "--format=tar.gz", "-o", self.root / "lalia.tar.gz", other)
        self.rebind_source()
        self.invoke("verify", self.binary, error="Wrong Lalia source revision")
        self.binary.unlink()
        self.source.unlink()
        self.make("Wrong Lalia source revision")

    def test_dirty_wrong_pack_stamp_and_index(self):
        edit = self.repo / "untracked"
        edit.touch()
        self.make("clean")
        edit.unlink()
        self.pack.write_bytes(b"wrong")
        self.make("Wrong Guix pack")
        self.write_pack("unverified")
        self.inventory()
        self.make("Packed revision differs")
        self.write("notices/THIRD-PARTY.txt", "Lalia Linux unverified\n")
        self.inventory()
        self.make("Wrong materials revision")

    def test_private_pair_is_never_a_release_even_with_valid_hashes(self):
        self.make()
        self.invoke("verify", self.binary, public=True, error="store.tar is internal")

    def linked_kit(self, guix, *, extra_recipe):
        kit = self.work / "kit"
        if kit.exists():
            shutil.rmtree(kit)
        for name in ("notices", "cargo/index"):
            shutil.copytree(self.root / name, kit / name)
        for name in ("BUILD.md", "PATENTS", "lalia.tar.gz", "registry-links.json",
                     "flutter/deps.json", "flutter/sdk.patch"):
            (kit / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(self.root / name, kit / name)
        (kit / "flutter/tools.lock").write_bytes(self.tools)
        # The linked kit follows the builder's plan, independently of
        # omissions injected into the full collection under test.
        (kit / "guix.json").write_text(json.dumps(self.plan))
        (kit / "upstream.json").write_text("{}")
        (kit / "guix-links.json").write_text(json.dumps({
            output: dict(url="https://example.org/" + Path(output).name, sha256="a" * 64, format="file")
            for output in self.plan["fixed"].values()}))
        (kit / "recipes").mkdir()
        for path in self.plan["input"]:
            (kit / "recipes" / Path(path).name).write_text("recipe")
        if extra_recipe:
            (kit / "recipes/renamed.tar").write_bytes(b"private collection")
        subprocess.run([sys.executable, "-c",
                        "import runpy,sys; from pathlib import Path\n"
                        "kit=Path(sys.argv[1]); links=runpy.run_path('tool/linux-links.py')\n"
                        "(kit/'library-links.html').write_bytes(links['render'](kit,sys.argv[2]))\n"
                        "(kit/'SHA256SUMS').write_bytes(links['materials']['inventory'](kit))",
                        kit, guix], cwd=self.repo, check=True)
        return kit

    def gate(self, fail=""):
        # Stand in for the external Guix shells. Execute the real assembler
        # and verifier; never recursively launch this suite from its fixture.
        guix = self.work / "guix"
        guix.write_text(f"#!{sys.executable}\nplan = {self.plan!r}\n" + r'''
import gzip, json, os, sys
from pathlib import Path
if sys.argv[1] == "repl" and sys.argv[4].endswith("linux-fixed.scm"):
    for drv, output in plan["fixed"].items():
        print(drv, output, "file", "a" * 64, sep="\t")
    sys.exit()
env = os.environ
output = Path(env["OUTPUT"])
assert not output.exists()
assert Path(env["TMPDIR"]).stat().st_mode & 0o077 == 0
cmd = sys.argv
if cmd[1] == "describe":
    print(json.dumps([dict(name="guix", commit="1" * 40)]))
    sys.exit()
if cmd[1] == "repl":
    assert cmd[2:5] == ["-q", "--", "tool/linux-materials.scm"]
    assert cmd[5:] == sorted(plan["root"])
    for key in ("root", "fixed", "bootstrap", "licenses"):
        for path, value in plan[key].items():
            print(key, path, json.dumps(value) if key == "licenses" else value, sep="\t")
    for path in plan["input"]:
        print("input", path, sep="\t")
    sys.exit()
while "--" in cmd:
    cmd = cmd[cmd.index("--") + 1:]
if cmd[0] == "sh" and cmd[3] == "linux-links":
    assert sys.argv[1:7] == ["time-machine", "-C", "channels.scm", "--", "shell", "--pure"]
    assert cmd[-3:-1] == ["--live", "--archive"]
    import tarfile
    kit = Path(cmd[6])
    with tarfile.open(cmd[-1], "w:gz") as archive:
        for path in sorted(kit.rglob("*")):
            if path.is_file():
                archive.add(path, "materials/" + str(path.relative_to(kit)))
        if env["FAIL"] == "store":
            archive.add(kit/"PATENTS", "materials/recipes/store.tar")
    step = "tool/linux-links.py"
elif cmd[0] == "tool/linux-pack-check":
    # Only the one-argument form exercises both engines.
    assert len(cmd) == 2 and sys.argv[1] == "time-machine"
    pack = Path(cmd[1])
    assert pack.is_file()
    step = "original" if pack == Path(env["ORIGINAL"]) else "final"
    if step == "final":
        assert pack.name == output.name + ".tar.gz"
        assert (pack.parent / (output.name + "-src.tar.gz")).is_file()
        if env["FAIL"] == "recompress":
            pack.write_bytes(gzip.compress(gzip.decompress(pack.read_bytes()), mtime=1))
else:
    assert cmd[0] == "python3" and sys.argv[1:6] == ["time-machine", "-C", "channels.scm", "--", "shell"]
    step = cmd[2] if cmd[1] == "tool/linux-distribution.py" else cmd[1]
with open(env["LOG"], "a") as log:
    print(step, file=log)
if step == env["FAIL"]:
    sys.exit("failed " + step)
if step == "verify" and env["FAIL"] == "collision":
    output.mkdir()
if cmd[:2] == ["python3", "tool/linux-distribution.py"]:
    os.execvp(cmd[0], cmd)
''')
        guix.chmod(0o755)
        log = self.work / "log"
        log.write_text("")
        env = dict(os.environ, PATH=f"{self.work}:{os.environ['PATH']}", OUTPUT=str(self.release),
                   ORIGINAL=str(self.pack), FAIL=fail, LOG=str(log))
        kit = self.linked_kit(guix, extra_recipe=fail == "extra-recipe")
        result = subprocess.run(["tool/linux-release", self.pack, self.root, self.release,
                                 "sdk", kit, "reviewed"], cwd=self.repo,
                                env=env, capture_output=True, text=True)
        self.assertEqual(result.returncode == 0, not fail, result.stderr)
        self.assertFalse(list(self.work.glob(".linux-release.*")))
        return log.read_text().splitlines(), result

    def test_release_gate(self):
        steps = ["tool/linux-materials-test.py", "tool/linux-distribution-test.py",
                 "tool/linux-links.py", "make", "original", "final", "verify", "check-rebuild"]
        for i, failure in enumerate(steps):
            with self.subTest(failure=failure):
                seen, result = self.gate(failure)
                self.assertEqual(seen, steps[:i + 1])
                self.assertIn("failed " + failure, result.stderr)
                self.assertFalse(self.release.exists())
        seen, result = self.gate()
        self.assertEqual(seen, steps)
        self.assertEqual(sorted(p.name for p in self.release.iterdir()), sorted([self.source.name, self.binary.name]))
        with tarfile.open(self.release / self.source.name) as source:
            names = source.getnames()
            self.assertIn("materials/guix-links.json", names)
            self.assertIn("materials/recipes/" + self.drv, names)
            self.assertFalse(any(Path(name).name == "store.tar" for name in names))
        self.assertIn(checksum(self.release / self.source.name), result.stdout)

    def test_release_rejects_internal_archive_in_linked_kit(self):
        for failure, reason in (("store", "store.tar is internal"),
                                ("extra-recipe", "Guix recipe set differs from plan")):
            with self.subTest(failure=failure):
                _, result = self.gate(failure)
                self.assertIn(reason, result.stderr)
                self.assertFalse(self.release.exists())

    def test_release_keeps_the_private_source_gate(self):
        (self.root / "store.tar").unlink()
        self.inventory()
        _, result = self.gate("incomplete")
        self.assertIn("Missing or empty: store.tar", result.stderr)
        self.assertFalse(self.release.exists())

    def test_release_checks_plan_even_if_a_source_and_its_row_are_both_omitted(self):
        fixed = self.plan["fixed"].copy()
        del fixed["/gnu/store/" + self.other_drv]
        self.write("guix.json", json.dumps(dict(self.plan, fixed=fixed)))
        self.write_store(omit=self.other)
        self.inventory()
        _, result = self.gate("missing-source")
        self.assertIn("Guix source plan differs from the builder", result.stderr)
        self.assertFalse(self.release.exists())

    def test_release_rejects_changed_bytes_and_output_race(self):
        _, result = self.gate("recompress")
        self.assertIn("changed during checks", result.stderr)
        self.assertFalse(self.release.exists())
        self.gate("collision")
        self.assertEqual(list(self.release.iterdir()), [])


if __name__ == "__main__":
    unittest.main()
