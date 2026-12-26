// The keys of the network, with a stand-in for `pass` that keeps plain files.
import assert from "node:assert/strict";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, beforeEach, test } from "node:test";
import { Stop, setup } from "../../deploy/relay/setup.mjs";
import { absent, address, bridgeEntry, bringBridge, copy, copyBridge, copyTo, entry, keepBridge, make, parse, read, readRelay, relayEntry } from "../keys.mjs";
import { service } from "./runtime.mjs";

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
// Mostly the first network, and a service that does not know one.
async function run(first = true, ask = () => Response.json({}, { status: 404 })) {
  const said = [];
  const worked = await make(line => said.push(line), first, ask);
  return { worked, said: said.join("\n") };
}

test("no message asks for new keys", async () => {
  const relay = async () => {
    const io = { token: readRelay, fetch: () => assert.fail("asked"), say: () => {}, ansible: () => assert.fail("changed") };
    const args = ["relay1.wilk.dev", "--binary", "relay", "--sha256", "0".repeat(64)];
    return assert.rejects(setup(args, io), error => error instanceof Stop && said.push(error.message) > 0);
  };
  const said = [];
  const all = async (wanted, first) => {
    said.length = 0;
    said.push(absent(read(), entry), absent(readRelay(), relayEntry));
    assert.equal(copyTo(own, line => said.push(line)), false);
    await relay();
    assert.equal(said.length, 4);
    for (const line of said) {
      assert.match(line, wanted);
      assert.match(line, /second copy/);
      assert.doesNotMatch(line, /node keys|--first-network|[Mm]ake (it|them)/);
    }
    assert.match(said[2], /^Nothing was copied\. /);
    assert.match(said[3], /^Nothing was changed\. .*lalia\/relay-token/);
  };
  await all(/This machine does not have[^]*only for a network that does not exist yet/);
  assert.ok((await run()).worked);
  process.env.FAULT = "show";
  await all(/could not be read[^]*same command again\.[^]*Do not make a new one/);
  process.env.FAULT = "";
  for (const path of [file, relayFile]) writeFileSync(path, "a password\n");
  await all(/holds something else/);
});

test("a network that exists gets no new keys", async () => {
  const mf = service(join(own, "service"), () => assert.fail("asked Discord"), { bindings: { PUBLIC_ORIGIN: address } });
  const there = (url, { signal, ...options }) => mf.dispatchFetch(url, options);
  try {
    for (const first of [false, true]) {
      const { worked, said } = await run(first, there);
      assert.equal(worked, false);
      assert.match(said, /has a network already.*none are made[^]*second copy[^]*Nothing was changed/);
    }
    // Without a clear answer nobody knows it, whatever the person says.
    const unclear = [[429, "{}"], [503, "{}"], [302, ""], [200, "{}"], [200, "a page"]]
      .map(([status, body]) => () => new Response(body, { status }));
    const none = () => new Response("{}", { status: 404 });
    for (const ask of [none, ...unclear, () => Promise.reject(new TypeError("synthetic: offline"))]) {
      const { worked, said } = await run(false, ask);
      assert.equal(worked, false);
      assert.match(said, /^This machine does not have[^]*Nothing was changed/);
      if (ask !== none) {
        const { worked, said } = await run(true, ask);
        assert.equal(worked, false, `keys after ${ask}`);
        assert.match(said, /gave no clear answer.*Run it again later\.\nNothing was changed/);
      }
      assert.ok(!existsSync(file) && !existsSync(relayFile));
    }
    // The keys are here: a lost token is made anew, also for a live network.
    assert.ok((await run()).worked);
    const keys = readFileSync(file, "utf8");
    rmSync(relayFile);
    assert.ok((await run(false, there)).worked);
    assert.equal(readFileSync(file, "utf8"), keys);
    assert.ok(readRelay());
  } finally {
    await mf.dispose();
  }
});

test("the keys are made once, and never shown", async () => {
  assert.equal(read(), undefined);
  const { worked, said } = await run();
  assert.ok(worked);
  const text = readFileSync(file, "utf8");
  for (const value of Object.values(JSON.parse(text))) assert.ok(!said.includes(value));
  const keys = read();
  assert.deepEqual(Object.keys(keys.secrets).sort(), ["MEMBER_KEY", "ROSTER_SIGNING_KEY"]);
  const again = await run();
  assert.ok(again.worked);
  assert.match(again.said, /there already.*has the right form/);
  assert.equal(readFileSync(file, "utf8"), text);
});

test("the relays get a token of their own, also beside older keys", async () => {
  assert.equal(readRelay(), undefined);
  assert.ok((await run()).worked);
  const [keys, first] = [readFileSync(file, "utf8"), readRelay()];
  assert.match(first, /^[0-9a-f]{64}$/);
  assert.ok(!keys.includes(first));
  rmSync(relayFile);
  const { worked, said } = await run();
  assert.ok(worked);
  assert.equal(readFileSync(file, "utf8"), keys);
  assert.notEqual(readRelay(), first);
  assert.ok(!said.includes(readRelay()));
  writeFileSync(relayFile, "a password\n");
  assert.equal((await run()).worked, false);
  assert.equal(readRelay(), null);
});

test("without a copy that can be read back there are no keys", async () => {
  for (const fault of ["insert", "show", "cut"]) {
    rmSync(file, { force: true });
    process.env.FAULT = fault;
    const { worked, said } = await run();
    assert.equal(worked, false, fault);
    assert.match(said, /Nothing uses it/);
    assert.ok(!said.includes("pass rm"));
    assert.match(said, { insert: /Try again once pass works/, show: /too late, run the same command again/, cut: /ask for help/ }[fault]);
    if (fault !== "show") continue;
    // The touch came too late. The same command is enough, and takes the keys that were saved.
    const saved = readFileSync(file, "utf8");
    assert.match((await run()).said, /could not be read\. If the PIN .* run the same command again/);
    process.env.FAULT = "";
    assert.ok((await run()).worked);
    assert.equal(readFileSync(file, "utf8"), saved);
  }
});

test("an entry that holds something else is left alone", async () => {
  writeFileSync(file, "a password\n");
  const { worked, said } = await run();
  assert.equal(worked, false);
  assert.match(said, /Nothing was changed/);
  assert.equal(readFileSync(file, "utf8"), "a password\n");
  assert.equal(read(), null);
  assert.equal(parse(JSON.stringify({ network: "0".repeat(64), memberKey: "0".repeat(64), signingKey: "00" })), null);
});

test("the second copy goes the way of the store", async () => {
  assert.equal(copy(), "node keys.mjs --copy /FOLDER/ON/ANOTHER/DISK");
  process.env.REMOTES = "origin";
  assert.equal(copy(), "pass git push");
});

test("a second copy is on another disk, and the same byte for byte", async () => {
  const folder = join(own, "nas");
  const copies = [join(folder, "network-keys.gpg"), join(folder, "relay-token.gpg")];
  const to = on => {
    const said = [];
    return { worked: copyTo(folder, line => said.push(line), on), said: said.join("\n") };
  };
  const other = path => path === folder ? "nas:/main" : "/dev/mapper/laptop";
  assert.match(to(other).said, /Nothing was copied.*does not have lalia\/network-keys/);
  assert.ok((await run()).worked);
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

test("the key of the bridge is kept once, and read back by the bridge's program", () => {
  const kept = join(store, `${bridgeEntry}.gpg`);
  const program = join(own, "lalia-bridge");
  // The real one says two public values. This one says a hash of the keys.
  writeFileSync(program, `#!/bin/sh
[ "$1" = prepare ] || exit 1
case "$* $(env)" in *73796e746865746963*) echo "bridge-the key is in an argument or a variable"; exit ;; esac
grep -q synthetic "$2/bridge/identity.cbor" || exit 1
echo "bridge-$(sha256sum < "$2/bridge/identity.cbor" | cut -c1-64)"
`);
  chmodSync(program, 0o700);
  const memory = join(own, "memory");
  mkdirSync(memory);
  process.env.XDG_RUNTIME_DIR = memory;
  const secret = "synthetic key, longer than what is left when it is cut";
  const folder = name => join(own, name);
  const keys = (name, text) => {
    mkdirSync(join(folder(name), "bridge"), { recursive: true });
    writeFileSync(join(folder(name), "bridge", "identity.cbor"), text);
  };
  const run = name => {
    const said = [];
    const worked = keepBridge(folder(name), program, line => said.push(line));
    assert.doesNotMatch(said.join(), new RegExp(`${secret}|${Buffer.from(secret).toString("hex")}`));
    assert.deepEqual(readdirSync(memory), [], "the keys were left there");
    return { worked, said: said.join("\n") };
  };
  // It must not make keys where none are.
  const first = [];
  assert.ok(bringBridge(folder("nothing"), program, line => first.push(line)));
  assert.match(first.join(), /^pass has no key of a bridge here\. So this is a first start/);
  assert.match(run("nothing").said, /No keys of a bridge can be read.*Nothing was changed/);
  assert.ok(!existsSync(folder("nothing")));
  keys("mine", secret);
  delete process.env.XDG_RUNTIME_DIR;
  assert.match(run("mine").said, /XDG_RUNTIME_DIR is not set/);
  assert.ok(!existsSync(kept));
  process.env.XDG_RUNTIME_DIR = memory;
  for (const fault of ["insert", "show", "cut"]) {
    process.env.FAULT = fault;
    assert.equal(run("mine").worked, false, fault);
    rmSync(kept, { force: true });
  }
  process.env.FAULT = "";
  assert.ok(run("mine").worked);
  const text = readFileSync(kept, "utf8");
  assert.equal(Buffer.from(text.trim(), "hex").toString(), secret);
  assert.match(run("mine").said, /there already/);
  // Later the import asks again: a key that cannot be read stops it.
  process.env.FAULT = "show";
  assert.equal(run("mine").worked, false);
  process.env.FAULT = "";
  // A new folder gets it, and one that has keys is left alone.
  const bring = name => {
    const said = [];
    const worked = bringBridge(folder(name), program, line => said.push(line));
    assert.doesNotMatch(said.join(), new RegExp(`${secret}|${Buffer.from(secret).toString("hex")}`));
    assert.deepEqual(readdirSync(memory), []);
    return { worked, said: said.join() };
  };
  const key = name => join(folder(name), "bridge", "identity.cbor");
  mkdirSync(folder("new"));
  delete process.env.XDG_RUNTIME_DIR;
  assert.match(bring("new").said, /XDG_RUNTIME_DIR is not set/);
  assert.deepEqual(readdirSync(folder("new")), []);
  process.env.XDG_RUNTIME_DIR = memory;
  const refused = () => {
    assert.match(bring("new").said, /^The key of a bridge is in pass .* cannot be read\. Nothing was changed\.$/);
    assert.deepEqual(readdirSync(folder("new")), []);
  };
  process.env.FAULT = "show";
  refused();
  process.env.FAULT = "";
  for (const wrong of ["a password", "", Buffer.from("no key").toString("hex")]) {
    writeFileSync(kept, wrong);
    refused();
    assert.equal(readFileSync(kept, "utf8"), wrong);
  }
  writeFileSync(kept, text);
  // A store without its key, and the rest of a try that was cut off.
  mkdirSync(join(folder("store"), "bridge"), { recursive: true });
  writeFileSync(join(folder("store"), "bridge", "lalia.sqlite3"), "rows");
  assert.match(bring("store").said, /has something of a bridge, but not its key/);
  assert.deepEqual(readdirSync(join(folder("store"), "bridge")), ["lalia.sqlite3"]);
  mkdirSync(join(folder("new"), "bridge"));
  writeFileSync(join(folder("new"), "bridge-key.new"), "half");
  assert.match(bring("new").said, /came back from lalia\/bridge-key/);
  assert.equal(readFileSync(key("new"), "utf8"), secret);
  assert.equal(statSync(key("new")).mode & 0o777, 0o600);
  assert.deepEqual(readdirSync(folder("new")), ["bridge"]);
  keys("another", "synthetic other key");
  assert.deepEqual(bring("another"), { worked: true, said: "" });
  assert.equal(readFileSync(key("another"), "utf8"), "synthetic other key");
  const other = run("another");
  assert.equal(other.worked, false);
  assert.match(other.said, /holds something else. Nothing was changed/);
  assert.equal(readFileSync(kept, "utf8"), text);
});

test("the copy of the bridge's key is a step of its own", async () => {
  const folder = join(own, "nas-bridge");
  mkdirSync(folder);
  const said = [];
  const other = path => path === folder ? "nas:/main" : "/dev/mapper/laptop";
  const to = () => copyBridge(folder, line => said.push(line), other);
  assert.equal(to(), false);
  assert.match(said.pop(), /Nothing was copied\. There is no lalia\/bridge-key/);
  writeFileSync(join(store, `${bridgeEntry}.gpg`), "encrypted");
  assert.ok((await run()).worked);
  assert.ok(copyTo(folder, () => {}, other));
  assert.deepEqual(readdirSync(folder).sort(), ["network-keys.gpg", "relay-token.gpg"]);
  assert.ok(to());
  assert.equal(readFileSync(join(folder, "bridge-key.gpg"), "utf8"), "encrypted");
});
