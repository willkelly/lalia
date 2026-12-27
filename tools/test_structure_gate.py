"""The hook inventory distinguishes a product implementation from a test hook."""
import unittest
from pathlib import Path

from structure_gate import CrateInfo, check_d_test_hooks, lex_rust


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
