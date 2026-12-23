"""Synthetic verified-post fixtures; no driver or Discord service required."""

from dataclasses import replace
import unittest

if __package__:
    from .outbound import Route
else:
    from outbound import Route


class OutboundTest(unittest.TestCase):
    def setUp(self):
        self.route = Route(network_id="ab" * 32, guild_id="1",
                           channel_id="2", enabled=True)
        self.post = {
            "network_id": "ab" * 32, "chat": "#discord-1-2", "scope": "public",
            "origin": "native", "kind": "text", "new": True, "event_id": "cd" * 32,
            "public_sender_name": "Zoë 音", "text": "  @everyone @here\n<@7> <@&8> 🎵  ",
        }

    def payload(self, **changes):
        return self.route.payload({**self.post, **changes}, destination=("1", "2"),
                                  delivery="unattempted")

    def test_only_exact_text_and_sender_cross_with_pings_and_embeds_disabled(self):
        self.assertEqual(self.payload(), {
            "username": "<Zoë 音>", "content": self.post["text"],
            "allowed_mentions": {"parse": []}, "flags": 4,
        })

    def test_opt_in_is_specific_to_both_ends(self):
        disabled = Route(network_id="ab" * 32, guild_id="1", channel_id="2")
        self.assertIsNone(disabled.payload(self.post, destination=("1", "2"),
                                           delivery="unattempted"))
        for target in (("3", "2"), ("1", "4"), ("1", "general"), None):
            with self.subTest(target=target):
                self.assertIsNone(self.route.payload(self.post, destination=target,
                                                     delivery="unattempted"))
        for chat in ("#general", "#discord-1-3", "#discord-2-2", "#discord-1-02",
                     "#other", "@mira", "General", "#discord-1-2 "):
            with self.subTest(chat=chat):
                self.assertIsNone(self.payload(chat=chat))
        self.assertIsNone(self.payload(network_id="ef" * 32))

    def test_invalid_routes_cannot_opt_in(self):
        for field in ("guild_id", "channel_id"):
            for bad in (2, "", "0", "02", "٢", str(2**64), "General"):
                with self.subTest(field=field, bad=bad), self.assertRaises(ValueError):
                    replace(self.route, **{field: bad})
        for bad in (dict(network_id=""), dict(enabled=1), dict(enabled="false")):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                replace(self.route, **bad)

    def test_only_explicit_new_native_public_text(self):
        for kind in ("system", "gap", "file", "folder", "library", "doc", "notes",
                     "calendar", "reaction", "reply", "edit", "delete", "unknown"):
            with self.subTest(kind=kind):
                self.assertIsNone(self.payload(kind=kind))
        for changes in (dict(origin="discord"), dict(origin={"source": "discord"}),
                        dict(origin=None), dict(scope="dm"), dict(scope="private"),
                        dict(new=False), dict(new=1), dict(new="true"),
                        dict(file={"id": "offer"}), dict(attachments=["photo"]),
                        dict(history=True), dict(reply_event="ef" * 32)):
            with self.subTest(changes=changes):
                self.assertIsNone(self.payload(**changes))

    def test_no_snapshot_or_private_name_fallback(self):
        for field in self.post:
            post = self.post.copy()
            del post[field]
            with self.subTest(missing=field):
                self.assertIsNone(self.route.payload(post, destination=("1", "2"),
                                                     delivery="unattempted"))
        self.assertIsNone(self.payload(local_label="Private"))
        self.assertIsNone(self.payload(public_sender_name=None, self_name="Hint"))
        self.assertIsNone(self.payload(public_sender_name=None, local_label="Private"))

    def test_signed_key_and_attempt_status_are_required_on_every_call(self):
        for bad in (None, "", "client", "discord:1:2:3", "FF" * 32, "f" * 63, "f" * 65):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                self.payload(event_id=bad)
        for status in ("sent", "attempted", "uncertain", "in_flight", "unknown", None):
            with self.subTest(status=status):
                self.assertIsNone(self.route.payload(self.post, destination=("1", "2"),
                                                     delivery=status))
        # Equal bodies can be different events; policy has no hidden send history.
        self.assertEqual(self.payload(), self.payload(event_id="ef" * 32))

    def test_irc_names_reserve_brackets_and_preserve_complete_characters(self):
        for name, expected in [("a" * 128, "a" * 78), ("a" * 77 + "🎵", "a" * 77),
                               ("a" * 76 + "🎵", "a" * 76 + "🎵")]:
            self.assertEqual(self.payload(public_sender_name=name)["username"], f"<{expected}>")
        for bad in (None, "", "   ", " Alice", "A  B", "A\nB", "A\u202eB", "\u2800",
                    "\ud800", "a" * 129, "🎵" * 33):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                self.payload(public_sender_name=bad)

    def test_reserved_and_rejected_names_fall_back_without_enabling_mentions(self):
        for name in ("@everyone", "here", "a#b", "a:b", "myClyDe", "DISCORDian", "Ｄiscord"):
            self.assertEqual(self.payload(public_sender_name=name), {
                "username": "<lalia>", "content": f"<{name}> " + self.post["text"],
                "allowed_mentions": {"parse": []}, "flags": 4,
            })
        def fallback(status):
            return self.route.payload(self.post, destination=("1", "2"), delivery=status,
                                      name_rejected=True)
        self.assertEqual(fallback("unattempted")["content"], "<Zoë 音> " + self.post["text"])
        self.assertIsNone(fallback("uncertain"))
        with self.assertRaises(ValueError):
            self.payload(public_sender_name="here", text="x" * 1994)

    def test_text_limits_preserve_whole_messages(self):
        for text in ("x" * 2000, "🎵" * 1000):
            self.assertEqual(self.payload(text=text)["content"], text)
        for text in (None, "", " \n", "\ud800", "x\0y", "x\x1by", "x" * 2001, "🎵" * 1000 + "x"):
            with self.assertRaises(ValueError):
                self.payload(text=text)
