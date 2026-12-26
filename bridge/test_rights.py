"""What the command for the bot's right to read prints. Nothing here opens a connection."""

from contextlib import redirect_stdout
import io
import json
import unittest

if __package__:
    from . import rights
else:
    import rights


TOKEN = "made-up-token"
ANSWER = {"id": "4711", "name": "Lalia of Ada", "owner": {"username": "ada"}}


class Rights(unittest.TestCase):
    def said(self, answer, status=200):
        asked = []

        def request(token, path):
            asked.append((token, path))
            if isinstance(answer, Exception):
                raise answer
            return status, {}, json.dumps(answer).encode() if answer else b"no JSON"

        with redirect_stdout(io.StringIO()) as out:
            may = rights.main(lambda _: TOKEN + "\n", request)
        self.assertEqual(asked, [(TOKEN, "/applications/@me")])
        for secret in (TOKEN, "4711", "Ada", "ada", str((answer or {}).get("flags") if isinstance(
                answer, dict) else "no number")):
            self.assertNotIn(secret, out.getvalue())
        return may, out.getvalue().splitlines()

    def test_two_bits_and_one_answer(self):
        for flags, big, small in ((1 << 18, "yes", "no"), (1 << 19 | 1 << 23, "no", "yes"),
                                  (3 << 18, "yes", "yes"), (1 << 17 | 1 << 20, "no", "no")):
            with self.subTest(flags=flags):
                may, lines = self.said({**ANSWER, "flags": flags})
                self.assertEqual(may, flags & 3 << 18 != 0)
                self.assertEqual([line.rpartition(": ")[2] for line in lines],
                                 [big, small, "yes" if may else "no"])
                self.assertTrue(lines[0].startswith("Bit 18") and lines[1].startswith("Bit 19"))

    def test_no_answer_is_no_yes(self):
        for answer, status in ((ANSWER, 200), ({**ANSWER, "flags": None}, 200), ([], 200),
                               ({**ANSWER, "flags": 1 << 19}, 401), (ANSWER, 500), (None, 200),
                               (ConnectionResetError(TOKEN), 200), (ValueError(TOKEN), 200)):
            with self.subTest(answer=answer, status=status):
                may, lines = self.said(answer, status)
                self.assertFalse(may)
                self.assertEqual(len(lines), 1)


if __name__ == "__main__":
    unittest.main()
