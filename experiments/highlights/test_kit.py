"""Share signed highlight bundles between an author and a Linux recipient."""
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


class Sharing(unittest.TestCase):
    def test_recipient(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        author = Path(temp.name) / "author"
        recipient = Path(temp.name) / "recipient"
        author.mkdir()
        recipient.mkdir()
        cli = os.environ["LALIA_HIGHLIGHT_CLI"]
        env = os.environ.copy()
        for key in list(env):
            if key.startswith("SSH_"):
                del env[key]

        def invoke(*args, cwd=recipient, fails=False, reason=None):
            result = subprocess.run([cli, *args], cwd=cwd, env=dict(env, HOME=str(cwd)),
                                    encoding="utf-8", capture_output=True)
            if fails or reason:
                self.assertGreater(result.returncode, 0, args)
                if reason:
                    self.assertIn(reason, result.stderr)
            else:
                self.assertEqual(result.returncode, 0, result.stderr)
            return result.stdout

        def keygen(*args):
            subprocess.run(["ssh-keygen", *args], cwd=author, env=dict(env, HOME=str(author)),
                           stdin=subprocess.DEVNULL, check=True)

        for key in ("publisher", "other"):
            keygen("-q", "-t", "ed25519", "-N", "", "-C", "test", "-f", key)
        friends = Path(__file__).with_name("friends.wat").read_bytes()
        (author / "friends.wat").write_bytes(friends)
        (author / "changed.wat").write_bytes(friends + b"\n;; changed\n")

        def share(label, key, component):
            header = label + ".header"
            bundle = label + ".lalia"
            invoke("header", key + ".pub", "friends", component, header, cwd=author)
            keygen("-q", "-Y", "sign", "-n", "lalia-extension", "-f", key, header)
            invoke("pack", header, header + ".sig", component, bundle, cwd=author)
            incoming = recipient / bundle
            shutil.copyfile(author / bundle, incoming)
            pin = hashlib.sha256(incoming.read_bytes()).hexdigest()
            self.assertIn("bundle sha256 " + pin, invoke("inspect", bundle).splitlines())
            return pin

        pin = share("original", "publisher", "friends.wat")
        changed = share("changed", "publisher", "changed.wat")
        other = share("other", "other", "friends.wat")
        invoke("pack", "original.header", "other.header.sig", "friends.wat",
               "invalid.lalia", cwd=author, fails=True)
        shutil.rmtree(author)

        incoming = recipient / "original.lalia"
        original = incoming.read_bytes()
        slot = recipient / "local/filter-friends.lalia"
        # A valid package through a link is not a regular-file selection.
        (recipient / "alias.lalia").symlink_to(incoming)
        invoke("inspect", "alias.lalia", reason="expected a regular file")
        linked = recipient / "linked"
        linked.mkdir(mode=0o700)
        (recipient / "alias").symlink_to(linked, target_is_directory=True)
        invoke("list", "alias", reason="expected a library directory")
        (linked / ".lock").symlink_to(incoming)
        invoke("list", "linked", reason="bad lock")
        self.assertEqual(incoming.read_bytes(), original)
        # With no launcher, the reviewed example reaches the missing worker;
        # any other component must be refused before that step.
        worker = env["LALIA_HIGHLIGHT_WORKER"]
        env["LALIA_HIGHLIGHT_WORKER"] = str(recipient / "missing-worker")
        self.assertIn("bundle sha256 " + changed, invoke("inspect", "changed.lalia"))
        invoke("install", "local", "changed.lalia", changed, reason="inspection only")
        invoke("install", "local", incoming.name, pin, reason="NotFound")
        self.assertFalse(slot.exists())
        env["LALIA_HIGHLIGHT_WORKER"] = worker
        invoke("install", "local", incoming.name, changed, fails=True)
        self.assertFalse(slot.exists())
        invoke("install", "local", incoming.name, pin)
        incoming.unlink()
        self.assertIn("friends", invoke("list", "local"))
        self.assertEqual(slot.read_bytes(), original)

        for bundle, new_pin in (("changed.lalia", changed), ("other.lalia", other)):
            invoke("update", "local", bundle, pin, new_pin, fails=True)
            self.assertEqual(slot.read_bytes(), original)
        # A previous version in the slot may be replaced without running it.
        slot.write_bytes((recipient / "changed.lalia").read_bytes())
        incoming.write_bytes(original)
        invoke("update", "local", incoming.name, pin, pin, fails=True)
        self.assertEqual(slot.read_bytes(), (recipient / "changed.lalia").read_bytes())
        invoke("update", "local", incoming.name, changed, pin)
        self.assertEqual(slot.read_bytes(), original)
        incoming.unlink()
        invoke("remove", "local", "friends", other, fails=True)
        self.assertEqual(slot.read_bytes(), original)
        invoke("remove", "local", "friends", pin)
        self.assertFalse(slot.exists())
        self.assertEqual(invoke("list", "local"), "")
        # The fixture pins the reviewed component. Any publisher may sign
        # it for an empty slot. Only that publisher can replace the copy.
        target = recipient / "other.lalia"
        invoke("install", "local", target.name, other)
        self.assertEqual(slot.read_bytes(), target.read_bytes())
        invoke("remove", "local", "friends", pin, fails=True)
        invoke("remove", "local", "friends", other)
        slot.symlink_to(target)
        invoke("update", "local", target.name, other, other, reason="expected a regular file")
        invoke("remove", "local", "friends", other, reason="expected a regular file")
        self.assertTrue(slot.is_symlink())
        self.assertEqual(hashlib.sha256(target.read_bytes()).hexdigest(), other)


if __name__ == "__main__":
    unittest.main()
