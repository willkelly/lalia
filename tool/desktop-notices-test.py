#!/usr/bin/env python3
"""Every Rust crate of the three desktop apps has its license, whichever system this runs on.

    cargo fetch --locked && python3 tool/desktop-notices-test.py
"""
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


if __name__ == "__main__":
    unittest.main()
