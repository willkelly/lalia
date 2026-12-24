// The keys of the network, with a stand-in for `pass` that keeps plain files.
import assert from "node:assert/strict";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, beforeEach, test } from "node:test";
import { copy, copyTo, entry, make, parse, read, readRelay, relayEntry } from "../keys.mjs";

const own = mkdtempSync(join(tmpdir(), "keys-"));
const store = join(own, "store");
const file = join(store, `${entry}.gpg`);
const relayFile = join(store, `${relayEntry}.gpg`);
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
  assert.match(again.said, /there already.*has the right form/);
  assert.equal(readFileSync(file, "utf8"), text);
});

test("the relays get a token of their own, also beside older keys", () => {
  assert.equal(readRelay(), undefined);
  assert.ok(run().worked);
  const [keys, first] = [readFileSync(file, "utf8"), readRelay()];
  assert.match(first, /^[0-9a-f]{64}$/);
  assert.ok(!keys.includes(first));
  rmSync(relayFile);
  const { worked, said } = run();
  assert.ok(worked);
  assert.equal(readFileSync(file, "utf8"), keys);
  assert.notEqual(readRelay(), first);
  assert.ok(!said.includes(readRelay()));
  writeFileSync(relayFile, "a password\n");
  assert.equal(run().worked, false);
  assert.equal(readRelay(), null);
});

test("without a copy that can be read back there are no keys", () => {
  for (const fault of ["insert", "show", "cut"]) {
    rmSync(file, { force: true });
    process.env.FAULT = fault;
    const { worked, said } = run();
    assert.equal(worked, false, fault);
    assert.match(said, /Nothing uses it/);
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
  assert.equal(copy(), "node keys.mjs --copy /FOLDER/ON/ANOTHER/DISK");
  process.env.REMOTES = "origin";
  assert.equal(copy(), "pass git push");
});

test("a second copy is on another disk, and the same byte for byte", () => {
  const folder = join(own, "nas");
  const copies = [join(folder, "network-keys.gpg"), join(folder, "relay-token.gpg")];
  const to = on => {
    const said = [];
    return { worked: copyTo(folder, line => said.push(line), on), said: said.join("\n") };
  };
  const other = path => path === folder ? "nas:/main" : "/dev/mapper/laptop";
  assert.match(to(other).said, /First: node keys.mjs/);
  assert.ok(run().worked);
  assert.match(to().said, /does not exist.* Nothing was copied/);
  mkdirSync(folder);
  // As when the network folder is not mounted, with the real question.
  assert.match(to().said, /same disk as pass. Is the other disk mounted/);
  assert.ok(!copies.some(existsSync));

  writeFileSync(copies[1], "older");
  assert.match(to(other).said, /something else than the entry/);
  assert.equal(readFileSync(copies[1], "utf8"), "older");
  rmSync(copies[1]);
  for (const time of ["first", "again"]) {
    const { worked, said } = to(other);
    assert.ok(worked, time);
    assert.match(said, /on nas:\/main, the same byte for byte/);
    assert.ok(!said.includes(readRelay()));
    assert.deepEqual(copies.map(c => readFileSync(c)), [file, relayFile].map(f => readFileSync(f)));
  }
});
