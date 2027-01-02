"""Checks for API snapshots, test hooks and app hints."""
import tempfile
import unittest
from pathlib import Path

from structure_gate import (CrateInfo, check_d_test_hooks, check_j_hints, lacks_hybrid_key_exchange, lex_rust,
                            snapshot_problems)


class Snapshots(unittest.TestCase):
    def test_missing_and_unexpected_snapshots_even_when_the_count_matches(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            normal = root / "screen.normal.api.txt"
            support = root / "screen.test-support.api.txt"
            expected = {normal.name, support.name}
            normal.touch()
            support.touch()
            self.assertEqual(snapshot_problems(root, expected), [])
            retired = support.rename(root / "retired.normal.api.txt")
            self.assertEqual(snapshot_problems(root, expected), [
                f"  FAIL missing snapshot: {support}",
                f"  FAIL unexpected snapshot: {retired}",
            ])


class KeyExchange(unittest.TestCase):
    def test_the_hybrid_must_come_from_a_normal_dependency(self):
        def iroh(kind, *features):
            return {"name": "iroh", "kind": kind, "features": list(features)}

        self.assertFalse(lacks_hybrid_key_exchange([iroh(None, "tls-ring-ml-kem", "unstable-net-report")]))
        self.assertTrue(lacks_hybrid_key_exchange([iroh(None, "tls-ring"), iroh("dev", "tls-ring-ml-kem")]))
        for part in ({"target": "cfg(target_os = \"linux\")"}, {"optional": True}):
            with self.subTest(part=part):
                self.assertTrue(lacks_hybrid_key_exchange([iroh(None, "tls-ring-ml-kem") | part]))
        self.assertTrue(lacks_hybrid_key_exchange([{"name": "tokio", "kind": None, "features": ["tls-ring-ml-kem"]}]))


class Hints(unittest.TestCase):
    def test_only_shared_hints_can_cover_another_button(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder).resolve()
            ui = root / "app/lib/ui"
            ui.mkdir(parents=True)
            self.assertFalse(check_j_hints(root)[0])
            (ui / "hint.dart").write_text("RawTooltip(child: IconButton())")
            pane = ui / "pane.dart"
            pane.write_text("// Use Hint.button instead of IconButton.\n"
                            "Hint.button('Go', icon, go, style: IconButton.styleFrom())\n"
                            "PopupMenuButton<void>(\n  tooltip: '', itemBuilder: items)")
            self.assertTrue(check_j_hints(root)[0])
            for source in ("Tooltip(message: words)", "RawTooltip (", "IconButton.filled(",
                           "Button(tooltip: 'More')", "Button(tooltip:\n label)",
                           "PopupMenuButton(child: PopupMenuButton(tooltip: ''))"):
                with self.subTest(source=source):
                    pane.write_text("\n" + source)
                    ok, lines = check_j_hints(root)
                    self.assertFalse(ok)
                    self.assertIn("app/lib/ui/pane.dart:2:", lines[1])


class TestHooks(unittest.TestCase):
    def allowed(self, attribute):
        root = Path.cwd()
        path = root / "src/lib.rs"
        crate = CrateInfo("example", "example", root / "Cargo.toml", root, path.parent,
                          True, {"capture", "test-support"}, [])
        source = f"#[{attribute}]\nfn item() {{}}"
        raw = {path: (source.splitlines(), lex_rust(source))}
        passed, _ = check_d_test_hooks(root, [(crate, path)], raw)
        return passed

    def test_product_code_can_also_run_in_tests(self):
        for condition in (
            "any(windows, test)",
            'any(feature = "capture", feature = "test-support")',
            'all(feature = "capture", any(target_os = "macos", test))',
            'any(test, all(windows, feature = "capture"),)',
        ):
            with self.subTest(condition=condition):
                self.assertTrue(self.allowed(f"cfg({condition})"))

    def test_no_product_alternative(self):
        for condition in (
            "test",
            "all(test, windows)",
            'any(test, feature = "test-support")',
            'all(test, any(windows, target_os = "macos"))',
            "any(all(windows, test), test)",
            'any(test, all(windows, feature = "test-support"))',
            "any(test, not(test))",
            "any(test, all(windows, unix))",
            'any(test, feature = "unknown")',
            'any(test, target_os = "unknown")',
        ):
            with self.subTest(condition=condition):
                self.assertFalse(self.allowed(f"cfg({condition})"))
        self.assertFalse(self.allowed("cfg_attr(windows, cfg(test))"))


if __name__ == "__main__":
    unittest.main()
