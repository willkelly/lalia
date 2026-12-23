// The keys of the network, with a stand-in for `pass` that keeps plain files.
import assert from "node:assert/strict";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, beforeEach, test } from "node:test";
import { copy, entry, make, parse, read } from "../keys.mjs";

const own = mkdtempSync(join(tmpdir(), "keys-"));
const store = join(own, "store");
const file = join(store, `${entry}.gpg`);
after(() => rmSync(own, { recursive: true }));
writeFileSync(join(own, "pass"), `#!/bin/sh
for last; do :; done
file="$PASSWORD_STORE_DIR/$last.gpg"
case "$FAULT $1" in
  *" git") echo "$REMOTES" ;;
  "insert insert") exit 1 ;;
  "show show") exit 1 ;;
  "cut insert") head -c 40 > "$file" ;;
  *" insert") cat > "$file" ;;
  *" show") cat "$file" ;;
esac
`);
chmodSync(join(own, "pass"), 0o700);
process.env.PATH = `${own}:${process.env.PATH}`;
process.env.PASSWORD_STORE_DIR = store;

beforeEach(() => {
  rmSync(store, { recursive: true, force: true });
  mkdirSync(join(store, "lalia"), { recursive: true });
  process.env.FAULT = "";
});
function run() {
  const said = [];
  const worked = make(line => said.push(line));
  return { worked, said: said.join("\n") };
}

test("the keys are made once, and never shown", () => {
  assert.equal(read(), null);
  const { worked, said } = run();
  assert.ok(worked);
  const text = readFileSync(file, "utf8");
  for (const value of Object.values(JSON.parse(text))) assert.ok(!said.includes(value));
  const keys = read();
  assert.deepEqual(Object.keys(keys.secrets).sort(), ["MEMBER_KEY", "ROSTER_SIGNING_KEY"]);
  const again = run();
  assert.ok(again.worked);
  assert.match(again.said, /there already.*they work/);
  assert.equal(readFileSync(file, "utf8"), text);
});

test("without a copy that can be read back there are no keys", () => {
  for (const fault of ["insert", "show", "cut"]) {
    rmSync(file, { force: true });
    process.env.FAULT = fault;
    const { worked, said } = run();
    assert.equal(worked, false, fault);
    assert.match(said, /Nothing uses them/);
    assert.equal(said.includes("pass rm"), existsSync(file));
  }
});

test("an entry that holds something else is left alone", () => {
  writeFileSync(file, "a password\n");
  const { worked, said } = run();
  assert.equal(worked, false);
  assert.match(said, /Nothing was changed/);
  assert.equal(readFileSync(file, "utf8"), "a password\n");
  assert.equal(read(), null);
  assert.equal(parse(JSON.stringify({ network: "0".repeat(64), memberKey: "0".repeat(64), signingKey: "00" })), null);
});

test("the second copy goes the way of the store", () => {
  assert.equal(copy(), `cp '${file}' /FOLDER/ON/ANOTHER/DISK/`);
  process.env.REMOTES = "origin";
  assert.equal(copy(), "pass git push");
});
