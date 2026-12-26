"""planted.py on a small crate with the names of the real one: what it must show, and what not."""
import contextlib
import importlib.util
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
import unittest.mock
from pathlib import Path

TOOL = Path(__file__).with_name("planted.py")
FILES = {
    "Cargo.toml": '[workspace]\nmembers = ["backend/node"]\nresolver = "3"\n',
    "Cargo.lock": 'version = 4\n\n[[package]]\nname = "lalia-node"\nversion = "0.0.0"\n',
    "backend/node/Cargo.toml": '[package]\nname = "lalia-node"\nversion = "0.0.0"\nedition = "2024"\n',
    "backend/node/src/lib.rs": "pub mod sync;\n",
    "backend/node/src/sync.rs": """
pub fn charge(out: &mut Vec<u32>) {
    out.push(1);
}
pub fn wake(out: &mut Vec<u32>) {
    out.push(2);
}
pub fn later(out: &mut Vec<u32>) {
    out.push(3);
}
pub fn unused(out: &mut Vec<u32>) {
    out.push(4);
}
pub fn unseen(out: &mut Vec<u32>) {
    out.push(5);
}
// The ends of these places are easy to miss, and then nothing compiles.
pub fn shapes(n: u32) -> u32 {
    let one = matches!(n, x if x == 1);
    if one {
        return 0;
    }
    println! { "{n}" }
    let after = n + 1;
    after
}
// Without the first drop the compiler names only what stands around it.
struct Look<'a>(&'a String);
impl Drop for Look<'_> {
    fn drop(&mut self) {}
}
pub fn moved(word: String) {
    let look = Look(&word);
    drop(look);
    drop(word);
}
""",
    "backend/node/tests/support/sync_peer_bridge.rs": "pub const BATCHES: std::ops::Range<u64> = 13..19;\n",
    "backend/node/tests/sync_peers.rs": """
use lalia_node::sync::*;
#[path = "support/sync_peer_bridge.rs"]
mod bridge;

fn side_by_side(_: &str, _: std::ops::Range<u64>) {}

#[test]
fn commands_loss_and_restart() {
    side_by_side("bridge", bridge::BATCHES);
    side_by_side("strays", 19..20);
    for batches in [0..7, 7..10] {
        side_by_side("history", batches);
    }
    let batch = std::env::var("LALIA_BATCH").unwrap();
    let mut out = Vec::new();
    charge(&mut out);
    assert_eq!(out, [1], "one charge");
    wake(&mut out);
    if out.len() != 2 {
        panic!("no node moved for 60s");
    }
    if batch == "3" {
        later(&mut out);
        assert_eq!(out.pop(), Some(3), "later");
    }
    unseen(&mut out);
}
""",
}
COMMAND = (
    "HEGEL_SEED=145 cargo test --offline --locked --release -p lalia-node "
    "--test sync_peers -- --exact commands_loss_and_restart"
)


def patch(old, new):
    rows = FILES["backend/node/src/sync.rs"].splitlines()
    at = rows.index(old) + 1
    name = "backend/node/src/sync.rs"
    return f"--- a/{name}\n+++ b/{name}\n@@ -{at} +{at} @@\n-{old}\n+{new} // PLANTED\n"


class Planted(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        # Without them the tool ends at once, and one test would wait for ever for its fault.
        if missing := [name for name in ("cargo", "git", "patch", "ps") if not shutil.which(name)]:
            raise RuntimeError(f"not installed here: {' '.join(missing)}")
        folder = tempfile.TemporaryDirectory()
        cls.addClassCleanup(folder.cleanup)
        cls.root = Path(folder.name) / "source"
        for name, text in FILES.items():
            (cls.root / name).parent.mkdir(parents=True, exist_ok=True)
            (cls.root / name).write_text(text)
        cls.tree = cls.tree_of(cls.root)
        cls.faults = Path(folder.name) / "faults"
        cls.faults.mkdir()
        cls.env = os.environ | {"CARGO_TARGET_DIR": str(Path(folder.name) / "target")}

    @staticmethod
    def tree_of(source):
        with tempfile.TemporaryDirectory() as other:
            shutil.copytree(source, other, dirs_exist_ok=True)
            for args in (["init", "-q"], ["add", "-A"], ["write-tree"]):
                run = subprocess.run(["git", "-C", other, *args], stdout=subprocess.PIPE, text=True, check=True)
            return run.stdout.strip()

    @contextlib.contextmanager
    def changed(self, name, old, new):
        """The copy with another text in one file."""
        before = FILES[name]
        self.assertIn(old, before)
        try:
            with unittest.mock.patch.dict(FILES, {name: before.replace(old, new)}):
                (self.root / name).write_text(FILES[name])
                yield
        finally:
            (self.root / name).write_text(before)

    def start(self, *args, tree=None):
        command = [sys.executable, "-B", TOOL, "--root", self.root, "--tree", tree or self.tree, *args]
        return subprocess.Popen(command, env=self.env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)

    def finish(self, tool):
        out, _ = tool.communicate()
        for name, text in FILES.items():
            self.assertEqual((self.root / name).read_text(), text, "the tool changed the source")
        return tool.returncode, out

    def run_tool(self, *args, **more):
        return self.finish(self.start(*args, **more))

    def write(self, name, text, red):
        for end, content in (("patch", text), ("cmd", COMMAND), ("red", red)):
            (self.faults / f"{name}.{end}").write_text(content)

    def fault(self, name, text, red):
        self.write(name, text, red)
        return self.run_tool(self.faults, name)

    def test_a_fault_is_shown_at_its_assertion_in_the_batch_that_draws_it(self):
        code, out = self.fault("real", patch("    out.push(3);", "    out.push(9);"), "code: Some(3)\nlater")
        self.assertIn("NOT SHOWN real (seed 145 batch 2): green", out)
        self.assertIn("FOUND real 145 3", out)
        self.assertEqual(code, 0, out)

    def test_no_effect_and_a_wrong_assertion_show_nothing(self):
        code, out = self.fault("idle", patch("    out.push(4);", "    out.push(9);"), "code: Some(3)")
        self.assertIn("NOT SHOWN idle: in none of 14 batches", out)
        self.assertEqual(code, 1, out)
        # The next run asks again, it does not repeat an old answer.
        self.assertNotIn("kept from an earlier run", self.run_tool(self.faults, "idle")[1])
        code, out = self.fault("wrong", patch("    out.push(1);", "    out.push(9);"), "code: Some(3)")
        self.assertIn("NOT SHOWN wrong (seed 145 batch 0): red", out)
        self.assertNotIn("\nSHOWN", out)
        self.assertEqual(code, 1, out)

    def test_the_limit_of_the_kit_counts_only_for_who_asks_for_it(self):
        still = patch("    out.push(2);", "    out.clear();")
        code, out = self.fault("still", still, "code:")
        self.assertIn("NOT SHOWN still (seed 145 batch 0): stood still", out)
        self.assertEqual(code, 1, out)
        code, out = self.fault("asked", still, "code: no node moved for")
        self.assertIn("SHOWN asked (seed 145 batch 0): stood still", out)
        self.assertEqual(code, 0, out)

    def test_a_crash_and_a_broken_build_show_nothing(self):
        code, out = self.fault("crash", patch("    out.push(1);", "    std::process::abort();"), "code:")
        self.assertIn("NOT SHOWN crash (seed 145 batch 0): crashed", out)
        self.assertEqual(code, 1, out)
        code, out = self.fault("broken", patch("    out.push(1);", "    out.push(true);"), "code:")
        self.assertIn("NOT SHOWN broken (seed 145 batch 0): does not compile", out)
        self.assertEqual(code, 1, out)

    def test_a_signal_ends_the_test_and_puts_the_source_back(self):
        pipe = self.faults / "pipe"
        os.mkfifo(pipe)
        endless = (
            f"    let mut f = std::fs::File::create({json.dumps(str(pipe))}).unwrap(); "
            'std::io::Write::write_all(&mut f, b"x").unwrap(); loop {}'
        )
        self.write("endless", patch("    out.push(1);", endless), "code:")
        tool = self.start(self.faults, "endless")
        with pipe.open("rb") as test:
            self.assertEqual(test.read(1), b"x")
            tool.terminate()
            code, out = self.finish(tool)
            self.assertEqual(code, 143, out)
            # The pipe ends when the test that holds it is gone.
            self.assertEqual(test.read(), b"")
        self.assertNotIn("SHOWN", out)

    def test_a_run_that_is_out_of_time_leaves_all_it_wrote_and_its_threads(self):
        # The limit has to be enough to build the crate as well.
        endless = '    std::io::Write::write_all(&mut std::io::stderr(), format!("first row {}\\n", "x".repeat(9000)).as_bytes()).unwrap(); fn stuck() { loop {} } stuck();'
        self.write("late", patch("    out.push(1);", endless), "code:")
        with unittest.mock.patch.dict(self.env, PLANTED_LIMIT="60"):
            code, out = self.run_tool(self.faults, "late")
        self.assertEqual(code, 1, out)
        self.assertIn("NOT SHOWN late (seed 145 batch 0): out of time", out)
        kept = Path(re.search("all of it: (.*)", out)[1]).read_text()
        self.assertIn("first row", kept)
        # Linux keeps 15 letters of the name of a thread.
        self.assertIn("commands_loss_a", kept.split("--- threads ---")[1])

    def test_every_place_is_judged_in_the_batches_that_pass_it(self):
        code, out = self.run_tool("--find")
        kinds = {row.split("\t")[2].split("::")[1].split()[0]: row.split("\t") for row in out.splitlines() if "\t" in row}
        self.assertEqual(
            {name: row[0] for name, row in kinds.items()},
            {"charge": "caught", "wake": "survived", "later": "caught", "unused": "not reached", "unseen": "survived",
             "shapes": "not reached", "moved": "cannot compile"},
            out,
        )
        self.assertIn("batch 3: ", kinds["later"][3])
        self.assertIn("batch 6 stood still", kinds["wake"][3])
        self.assertEqual(code, 1, out)
        self.assertEqual(self.run_tool("--find")[1].splitlines()[-1], out.splitlines()[-1])

    def test_a_copy_that_is_not_the_tree_is_refused(self):
        self.write("idle", patch("    out.push(4);", "    out.push(9);"), "code: Some(3)")
        for args in (["--find"], [self.faults, "idle"]):
            with self.changed("backend/node/src/lib.rs", "pub mod sync;", "pub mod sync; "):
                code, out = self.run_tool(*args)
                self.assertRegex(out, rf"^the copy is the tree {self.tree_of(self.root)}, not {self.tree}")
                self.assertEqual(code, 1, out)
            # Even if somebody gives the name of the tree with the fault in it.
            for left in ("    out.push(9); // PLANTED", "    out.push(4);\n}\nmod mutation {"):
                with self.changed("backend/node/src/sync.rs", "    out.push(4);", left):
                    code, out = self.run_tool(*args, tree=self.tree_of(self.root))
                    self.assertRegex(out, "^a planted fault is still in the source")
                    self.assertEqual(code, 1, out)

    def test_a_new_batch_of_the_history_is_played_too(self):
        self.write("idle", patch("    out.push(4);", "    out.push(9);"), "code: Some(3)")
        peers = "backend/node/tests/sync_peers.rs"
        with self.changed(peers, "19..20", "19..21"):
            out = self.run_tool(self.faults, "idle", tree=self.tree_of(self.root))[1]
            self.assertIn("NOT SHOWN idle (seed 145 batch 20): green", out)
            self.assertIn("in none of 15 batches", out)
        for unreadable in ("some(19)", "other"):
            with self.changed(peers, "19..20", unreadable):
                code, out = self.run_tool(self.faults, "idle", tree=self.tree_of(self.root))
                self.assertRegex(out, "^backend/node/tests/sync_peers.rs: ")
                self.assertEqual(code, 1, out)

    def test_the_batches_of_the_real_history_are_readable(self):
        spec = importlib.util.spec_from_file_location("planted", TOOL)
        planted = importlib.util.module_from_spec(spec)
        with unittest.mock.patch.dict(sys.modules, planted=planted):
            spec.loader.exec_module(planted)
        self.assertIn(0, planted.played(TOOL.parent.parent))


if __name__ == "__main__":
    unittest.main()
