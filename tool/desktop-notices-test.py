#!/usr/bin/env python3
"""Every Rust crate of the three desktop apps has its license, whichever system this runs on.

    cargo fetch --locked && python3 tool/desktop-notices-test.py
"""
import re
import unittest

import desktop_notices as notices


class Licenses(unittest.TestCase):
    def test_all_three_systems(self):
        systems = ("linux", "windows", "macos", "windows-voice", "windows-films", "macos-media")
        packages = {system: notices.crates(system) for system in systems}
        windows = {p["name"] for p in packages["windows"]}
        trial = {p["name"] for p in packages["windows-voice"]}
        self.assertLess(windows, trial)
        self.assertIn("tract-onnx", trial - windows)
        revision = "https://example.org/lalia/tree/abc"
        self.assertEqual(dict(notices.crate_sources(packages["windows-films"], revision)),
                         dict(notices.crate_sources(packages["windows-voice"], revision)))
        for system, found in packages.items():
            with self.subTest(system):
                self.assertEqual(notices.unlicensed(found), [])
                places = dict(notices.crate_sources(found, revision))
                by_name = {p["name"]: p for p in found}
                self.assertEqual("wasmtime" in by_name, system != "linux")
                if system != "linux":
                    self.assertIn("SHA-256", places[notices.crate(by_name["wasmtime"])])
                    for package in found:
                        if package["license"] == "Apache-2.0 WITH LLVM-exception":
                            texts = "".join(map(notices.text_of, notices.texts_of(package)))
                            self.assertIn("LLVM Exceptions", texts, package["name"])
                for name in ("chardetng", "encoding_rs", "core_detect", "multiversion_no_op"):
                    package = by_name[name]
                    files = {p.name: p for p in notices.texts_of(package)}
                    self.assertIn("Permission is hereby granted", files["LICENSE-MIT"].read_text("utf-8"))
                    self.assertIn("SHA-256", places[notices.crate(package)])
                    if name == "encoding_rs":
                        self.assertIn("Copyright © WHATWG", files["LICENSE-WHATWG"].read_text("utf-8"))
                for package in found:
                    address = places[notices.crate(package)]
                    self.assertTrue(address.startswith("https://"), address)
                    if package["source"] is None:
                        self.assertEqual(address, f"{revision}/backend/vendor/{package['name']}")
        notify, = [p for p in packages["linux"] if notices.crate(p) == notices.NOTIFY]
        terms = f"License: {notify['license']}\n" + "".join(map(notices.text_of, notices.texts_of(notify)))
        notices.check_notify(terms)
        with self.assertRaisesRegex(SystemExit, "notify .*missing or changed CC0"):
            notices.check_notify(terms.replace("Creative Commons CC0", "CC0"))
        used = {f"{p['name']}-{p['version']}" for found in packages.values() for p in found}
        added = {p.stem for p in (notices.EXTRA / "cargo").glob("*.txt")}
        self.assertEqual(added - used, set(), "texts of crates that are gone")

    def test_macos_has_the_crates_of_both_processors(self):
        found = {f"{p['name']} v{p['version']}" for p in notices.crates("macos")}
        for processor in ("aarch64", "x86_64"):
            tree = notices.output("cargo", "tree", "--locked", "--edges=normal", "--prefix=none", "--format={p}",
                                  f"--target={processor}-apple-darwin", "--no-default-features",
                                  "--features=bundled-sqlite", "--manifest-path", notices.ROOT / "backend/api/Cargo.toml")
            used = {" ".join(line.split()[:2]) for line in tree.splitlines() if not line.startswith("lalia-")}
            self.assertEqual(used - found, set(), processor)

    def test_every_flutter_plugin_is_named(self):
        app = notices.ROOT / "app"
        files = [f"lib{name}_plugin.so" for name in plugins(app / "linux")]
        files += [f"{name}_plugin.dll" for name in plugins(app / "windows")]
        files += re.findall(r"^import (\w+_macos)$", (app / "macos/Flutter/GeneratedPluginRegistrant.swift").read_text(), re.M)
        self.assertGreaterEqual(len(files), 3)
        for file in files:
            with self.subTest(file):
                self.assertEqual(sum(bool(re.fullmatch(name, file)) for name in notices.PARTS), 1)


def plugins(system):
    listed = (system / "flutter/generated_plugins.cmake").read_text()
    return re.search(r"FLUTTER_PLUGIN_LIST([\w\s]*)\)", listed)[1].split()


if __name__ == "__main__":
    unittest.main()
