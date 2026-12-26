"""A finding that is new is red, and so is one that is gone; a moved one is not."""
import json
import unittest

from clippy_new import differences, errors, findings, text


def line(lint, file, start, level="warning"):
    span = {"is_primary": True, "file_name": file, "byte_start": start}
    code = {"code": lint}
    return json.dumps({"message": {"level": level, "code": code, "spans": [span],
                                   "rendered": f"{level}: {lint}"}})


class Clippy(unittest.TestCase):
    def test_a_place_counts_once_and_other_lines_do_not(self):
        lines = [line("a", "x.rs", 5), line("a", "x.rs", 5), line("a", "x.rs", 9),
                 line("a", "x.rs", 1, "note"), '{"reason": "build-finished"}', "Checking x"]
        self.assertEqual(text(findings(lines)), "2 a x.rs\n")

    def test_a_broken_build_says_why(self):
        self.assertEqual(errors([line("a", "x.rs", 5), line("E0004", "x.rs", 9, "error"), "Checking x"]),
                         ["error: E0004"])

    def test_only_the_copies_of_other_libraries_are_left_out(self):
        lines = [line("a", "backend/vendor/x/src/lib.rs", 5), line("a", "backend/core/src/vendor.rs", 5)]
        self.assertEqual(text(findings(lines)), "1 a backend/core/src/vendor.rs\n")

    def test_new_and_gone_are_told_and_moved_is_not(self):
        known = text(findings([line("a", "x.rs", 5), line("b", "x.rs", 7)]))
        moved = text(findings([line("a", "x.rs", 6), line("b", "x.rs", 8)]))
        self.assertEqual(differences(known, moved), [])
        other = text(findings([line("a", "x.rs", 5), line("a", "x.rs", 6), line("c", "y.rs", 1)]))
        self.assertEqual(differences(known, other),
                         ["- 1 a x.rs", "- 1 b x.rs", "+ 1 c y.rs", "+ 2 a x.rs"])


if __name__ == "__main__":
    unittest.main()
