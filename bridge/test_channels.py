"""Synthetic Discord publication labels and refresh ordering."""

from itertools import product
import unittest

if __package__:
    from .channels import ChannelTitles, fitted, shown_name, valid_title
else:
    from channels import ChannelTitles, fitted, shown_name, valid_title


class ShownNameTest(unittest.TestCase):
    def test_a_name_is_kept_as_far_as_lalia_can_take_it(self):
        family, flag = "👩\u200d👩\u200d👧", "🇩🇪"
        for name, shown in (
                ("general", "general"), ("#1 fans", "#1 fans"), ("@here", "@here"),
                ("🎉", "🎉"), ("😀" * 32, "😀" * 32), ("👍🏽", "👍🏽"), (family, family),
                ("a\u202eb\u200f\u2028\nc", "abc"), ("  two words ", "two words"),
                ("", "discord 7"), ("\u202e\u200b", "discord 7"), ("\u3164 \u2800", "discord 7"),
                ("\ud83d", "discord 7"), (None, "discord 7"), (7, "discord 7"),
                ("e" + "\u0301" * 99, "discord 7"),  # One sign, and too long.
                ("😀" * 33, "😀" * 31 + "…"), (family * 14, family * 6 + "…"),
                (flag * 50, flag * 15 + "…"), ("é" * 100, "é" * 62 + "…")):
            with self.subTest(name=name):
                self.assertEqual(fitted(shown_name(name, "7"), "7", 128), shown)
                self.assertLessEqual(len(shown.encode()), 128)
                # The form is its own form, so it is never a new rename.
                self.assertEqual(fitted(shown_name(shown, "7"), "7", 128), shown)
        self.assertEqual(fitted("😀" * 100, "7", 400), "😀" * 100)


class ChannelTitlesTest(unittest.TestCase):
    def test_one_get_owns_the_reply_and_racing_signals_are_not_lost(self):
        for signals in product(("new", "old", "resume", "ready", "refresh"), repeat=3):
            for abort in (False, True):
                with self.subTest(signals=signals, abort=abort):
                    titles = ChannelTitles()
                    titles.begin("2")
                    for signal in signals:
                        if signal == "ready":
                            titles.reset()
                        elif signal == "resume":
                            titles.resume()
                        elif signal == "refresh":
                            titles.refresh("2")
                        else:
                            titles.refresh("2", signal)
                        for channel in ("2", "3"):
                            with self.assertRaises(RuntimeError):
                                titles.begin(channel)
                    if abort:
                        titles.abort("2")
                    else:
                        self.assertFalse(titles.finish("2", "stale"))
                    # A fresh history sweep owns the next GET after READY.
                    # Otherwise the dirty signal alone must wake the reader.
                    queued = "ready" not in signals
                    self.assertEqual(titles.changed.is_set(), queued)
                    self.assertEqual(titles.next_channel(), "2" if queued else None)
                    titles.begin("2")
                    published = titles.finish("2", "current")
                    if not published:
                        self.assertTrue(titles.changed.is_set())
                        self.assertEqual(titles.next_channel(), "2")
                        titles.begin("2")
                        self.assertTrue(titles.finish("2", "current"))
                    self.assertFalse(titles.changed.is_set())
                    self.assertIsNone(titles.next_channel())

    def test_hint_before_initial_fetch_is_checked_without_racing_history(self):
        titles = ChannelTitles()
        titles.refresh("2", "parlor")
        self.assertIsNone(titles.next_channel())
        titles.begin("2")
        self.assertFalse(titles.finish("2", "lobby"))
        self.assertEqual(titles.next_channel(), "2")
        titles.begin("2")
        self.assertTrue(titles.finish("2", "parlor"))
        self.assertIsNone(titles.next_channel())

    def test_replayed_hint_gets_one_confirmation_even_if_repeated_during_get(self):
        titles = ChannelTitles()
        titles.begin("2")
        self.assertTrue(titles.finish("2", "lobby"))
        titles.refresh("2", "obsolete")
        titles.resume()  # Replay precedes RESUMED and shares its GET.
        titles.begin("2")
        self.assertFalse(titles.finish("2", "lobby"))
        self.assertEqual(titles.next_channel(), "2")
        titles.refresh("2", "obsolete")
        titles.begin("2")
        titles.refresh("2", "obsolete")
        self.assertTrue(titles.finish("2", "lobby"))
        self.assertIsNone(titles.next_channel())
        self.assertFalse(titles.changed.is_set())

    def test_new_rename_supersedes_confirmation_and_ready_supersedes_get(self):
        titles = ChannelTitles()
        titles.begin("2")
        self.assertTrue(titles.finish("2", "lobby"))
        titles.refresh("2", "parlor")
        titles.begin("2")
        self.assertFalse(titles.finish("2", "lobby"))
        titles.begin("2")
        titles.refresh("2", "library")
        self.assertFalse(titles.finish("2", "parlor"))
        self.assertEqual(titles.next_channel(), "2")
        titles.begin("2")
        titles.reset()
        self.assertFalse(titles.finish("2", "library"))
        self.assertIsNone(titles.next_channel())

    def test_title_matches_signer_limits_without_rewriting(self):
        for name in ("Café ☕", "🙂" * 100, "نقاش", "👩‍💻", "events: spring", "10:30"):
            with self.subTest(name=name):
                self.assertTrue(valid_title(name))
        for name in (None, 42, "", " \u3000", "x" * 101, "🙂" * 101,
                     "see https://example.invalid", "//example.invalid", "WwW.example.invalid",
                     "<mailto:a@example.invalid>", "git+ssh:host", "\ud800"):
            with self.subTest(name=name):
                self.assertFalse(valid_title(name))

    def test_control_characters_and_direction_overrides(self):
        for control in ("\n\t\0\x7f\x85\u00ad\u061c\u200b\u200e\u200f\u2028\u2029"
                        "\u202a\u202b\u202c\u202d\u202e\u2060\u2066\u2067\u2068\u2069\ufeff"):
            with self.subTest(control=control):
                self.assertFalse(valid_title("a" + control + "b"))
