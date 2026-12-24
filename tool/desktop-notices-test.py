#!/usr/bin/env python3
"""Every Rust crate of the three desktop apps has its license, whichever system this runs on.

    cargo fetch --locked && python3 tool/desktop-notices-test.py
"""
import re
import unittest

import desktop_notices as notices


class Licenses(unittest.TestCase):
    def test_all_three_systems(self):
        packages = {system: notices.crates(system) for system in ("linux", "windows", "macos")}
        for system, found in packages.items():
            with self.subTest(system):
                self.assertEqual(notices.unlicensed(found), [])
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
