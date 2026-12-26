// Makes the two keys of the network and the token of its relays, and keeps them
// in `pass`, the only place besides Cloudflare and the relays. A lost key means a
// new network for everybody, so this counts only once the entry has been read
// back and works.
//   node keys.mjs                  says what is there, and makes a missing token
//   node keys.mjs --first-network  makes the keys, if there is no network yet
//   node keys.mjs --copy FOLDER    copies both entries, encrypted, to another disk
//   node keys.mjs --bridge FOLDER PROGRAM  keeps the key of the Discord bridge in
//                                  FOLDER there too. PROGRAM is lalia-bridge
//   node keys.mjs --bridge-back FOLDER PROGRAM  gives a new FOLDER the key that pass
//                                  has. Without an entry it only says so
//   node keys.mjs --copy-bridge FOLDER     copies that entry to another disk
import { spawnSync } from "node:child_process";
import { createHash, createPrivateKey, createPublicKey, generateKeyPairSync, randomBytes, sign, verify } from "node:crypto";
import { closeSync, existsSync, fsyncSync, mkdirSync, mkdtempSync, openSync, readFileSync, readdirSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { basename, join } from "node:path";
import { pathToFileURL } from "node:url";

export const address = "https://auth.wilk.dev";
export const entry = "lalia/network-keys";
export const relayEntry = "lalia/relay-token";
export const bridgeEntry = "lalia/bridge-key";
const file = entry => `${process.env.PASSWORD_STORE_DIR || `${homedir()}/.password-store`}/${entry}.gpg`;
const pass = (args, input) => spawnSync("pass", args, { input, encoding: "utf8",
  stdio: [input === undefined ? "inherit" : "pipe", "pipe", "inherit"] });

const openKey = hex => {
  if (!/^302e020100300506032b657004220420[0-9a-f]{64}$/.test(hex)) throw new Error("wrong form");
  return createPrivateKey({ key: Buffer.from(hex, "hex"), format: "der", type: "pkcs8" });
};
const publicHex = key => Buffer.from(createPublicKey(key).export({ format: "jwk" }).x, "base64url").toString("hex");

// The keys out of the text of the entry, or null. Says nothing of its content.
export function parse(text) {
  try {
    const { network, signingKey, memberKey } = JSON.parse(text);
    if (![network, memberKey].every(value => /^[0-9a-f]{64}$/.test(value))) return null;
    const key = openKey(signingKey);
    const probe = randomBytes(32);
    if (!verify(null, probe, createPublicKey(key), sign(null, probe, key))) return null;
    return { network, signer: publicHex(key), secrets: { ROSTER_SIGNING_KEY: signingKey, MEMBER_KEY: memberKey } };
  } catch {
    return null;
  }
}

const late = "If the PIN or the touch came too late, run the same command again.";
const show = what => {
  const { status, stdout } = pass(["show", what]);
  return status === 0 ? stdout : null;
};
// Null if the entry cannot be read, undefined if there is none.
export const read = () => existsSync(file(entry)) ? parse(show(entry)) : undefined;

// What the relays show to the service. Null and undefined as above.
export const parseRelay = text => /^[0-9a-f]{64}$/.exec(text?.trim())?.[0] ?? null;
export const readRelay = () => existsSync(file(relayEntry)) ? parseRelay(show(relayEntry)) : undefined;

// What to say without one of them. Neither a PIN that came too late nor another
// machine is a reason for new keys.
export const absent = (value, entry) => value === null
  ? `${entry} is in pass, but could not be read, or holds something else. ${late}
Otherwise bring it back from the second copy. Do not make a new one.`
  : `This machine does not have ${entry}. It is in pass on the machine that set up the network, and in the encrypted second copy: bring it from there.
New ones are only for a network that does not exist yet, see cloudflare/README.md.`;

// True if this service is live: deploy.mjs never puts it there without the keys
// of a network. It says that nobody has signed in with this code. False if what
// is live does not know the question. Every other answer leaves it open: null.
export async function exists(ask = fetch) {
  const [code, secret] = [0, 0].map(() => randomBytes(32).toString("base64url"));
  try {
    const reply = await ask(`${address}/network/ask`, { method: "POST", redirect: "manual", signal: AbortSignal.timeout(10_000),
      headers: { "Content-Type": "application/json" }, body: JSON.stringify({ code, secret }) });
    if (reply.status === 404) return false;
    return reply.status === 200 && (await reply.json()).refused === "expired" || null;
  } catch {
    return null;
  }
}
export const checkValue = token => createHash("sha256").update(token).digest("hex");

// Says which keys these are, without a part of them.
export const short = keys => createHash("sha256").update(keys.signer).digest("hex").slice(0, 8);

// The command that makes a second copy, as this store is kept.
export function copy() {
  const remotes = pass(["git", "remote"], "");
  return remotes.status === 0 && remotes.stdout.trim() ? "pass git push" : "node keys.mjs --copy /FOLDER/ON/ANOTHER/DISK";
}

// A network folder that is not mounted is an ordinary folder on this disk. The
// device number does not tell: on btrfs, / and /home have two on one disk.
function disk(folder) {
  const { status, stdout } = spawnSync("findmnt", ["-nvo", "SOURCE", "--target", folder], { encoding: "utf8" });
  return status === 0 && stdout.trim() || null;
}

// True if both entries are in the folder afterwards, byte for byte.
export function copyTo(folder, print, on = disk) {
  for (const [value, of] of [[read(), entry], [readRelay(), relayEntry]]) {
    if (value) continue;
    print(`Nothing was copied. ${absent(value, of)}`);
    return false;
  }
  return copyFiles([entry, relayEntry], folder, print, on) && (print(`Short name of the keys: ${short(read())}`), true);
}

// The same for the key of the bridge, alone.
export function copyBridge(folder, print, on = disk) {
  if (existsSync(file(bridgeEntry))) return copyFiles([bridgeEntry], folder, print, on);
  print(`Nothing was copied. There is no ${bridgeEntry} in pass here.`);
  return false;
}

function copyFiles(entries, folder, print, on) {
  const [here, there] = [on(file(entry)), existsSync(folder) && on(folder)];
  if (!here || !there || here === there) {
    print(here && there ? `${folder} is on the same disk as pass. Is the other disk mounted? Nothing was copied.`
      : `${folder} does not exist, or it cannot be told on which disk it is. Nothing was copied.`);
    return false;
  }
  for (const from of entries.map(file)) {
    const to = join(folder, basename(from));
    try {
      if (!existsSync(to)) writeFileSync(to, readFileSync(from), { mode: 0o600, flag: "wx", flush: true });
      if (!readFileSync(to).equals(readFileSync(from))) {
        print(`${to} is something else than the entry in pass, perhaps older keys. It was left as it is. Take another folder.`);
        return false;
      }
    } catch (error) {
      print(`${to} could not be written and read back (${error.code}). Look at it before you run this again.`);
      return false;
    }
  }
  print(`${entries.join(" and ")}: in ${folder}, on ${there}, the same byte for byte.`);
  return true;
}

// Saves `text` once, and reads it back. True if a good entry is there.
function keep(entry, what, text, good, print) {
  if (existsSync(file(entry))) {
    const held = show(entry);
    const there = Boolean(good(held));
    print(there ? `${what} there already, in pass as ${entry}. It can be read and has the right form. Nothing was changed.`
      : `There is an entry ${entry} in pass, but it ${held === null ? `could not be read. ${late}` : "holds something else."} Nothing was changed.`);
    return there;
  }
  const saved = pass(["insert", "--multiline", entry], `${text}\n`).status === 0;
  const back = saved ? show(entry) : null;
  if (back?.trim() !== text || !good(back)) {
    print(`${entry} could not be saved in pass and read back. Nothing uses it, so nothing is lost.`);
    // Nobody is told to remove anything from pass: the keys of the network lie there.
    print(!existsSync(file(entry)) ? "Try again once pass works."
      : back === null ? late : "What pass gave back is not what was saved. Leave it as it is, and ask for help.");
    return false;
  }
  print(`${what} now in pass as ${entry}, and could be read back from there.`);
  return true;
}

// The line of the bridge whose keys are in this folder: two public values. For a
// folder without keys the program would make new ones, so ask only with them.
const lineOf = (folder, program) => {
  const { status, stdout } = spawnSync(program, ["prepare", folder], { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] });
  return status === 0 && /^bridge-/.test(stdout) ? stdout.trim() : null;
};
const identity = folder => join(folder, "bridge", "identity.cbor");

// Whole or not at all, also if the computer stops in between.
const write = (folder, text) => {
  const half = join(folder, "bridge-key.new");
  rmSync(half, { force: true });
  writeFileSync(half, Buffer.from(text.trim(), "hex"), { mode: 0o600, flag: "wx", flush: true });
  mkdirSync(join(folder, "bridge"), { mode: 0o700, recursive: true });
  renameSync(half, identity(folder));
  for (const changed of [join(folder, "bridge"), folder]) {
    const open = openSync(changed);
    fsyncSync(open);
    closeSync(open);
  }
};

// Reading an entry back writes the key once, and only into memory.
const memory = print => {
  if (process.env.XDG_RUNTIME_DIR) return true;
  print("XDG_RUNTIME_DIR is not set. The key would be written to a disk to look at it, so nothing was done.");
  return false;
};

// The line of the keys in this entry, or null.
function lineIn(text, program) {
  if (!/^([0-9a-f]{2})+$/.test(text?.trim() ?? "")) return null;
  const back = mkdtempSync(join(process.env.XDG_RUNTIME_DIR, "bridge-key-"));
  try {
    write(back, text);
    return lineOf(back, program);
  } finally {
    rmSync(back, { recursive: true });
  }
}

// There can be only one bridge. So a new folder takes the key that is kept. False
// means that one is kept, and this folder can't have it.
export function bringBridge(folder, program, print) {
  if (existsSync(identity(folder))) return true;
  if (!existsSync(file(bridgeEntry))) {
    print("pass has no key of a bridge here. So this is a first start, and a new key is made. "
      + "If there was a bridge before, stop now: its key is needed, and pass on this computer does not have it.");
    return true;
  }
  if (!memory(print)) return false;
  if (existsSync(join(folder, "bridge")) && readdirSync(join(folder, "bridge")).length) {
    print(`${folder} has something of a bridge, but not its key. Take a new folder. Nothing was changed.`);
    return false;
  }
  const text = show(bridgeEntry);
  if (!lineIn(text, program)) {
    print(`The key of a bridge is in pass as ${bridgeEntry}, but it cannot be read. Nothing was changed.`);
    return false;
  }
  write(folder, text);
  print(`The key of the bridge came back from ${bridgeEntry} in pass.`);
  return true;
}

// True if pass has the key of this bridge, and the bridge's own program reads
// from it the same keys as from the folder.
export function keepBridge(folder, program, print) {
  if (!memory(print)) return false;
  const line = existsSync(identity(folder)) ? lineOf(folder, program) : null;
  if (!line) {
    print(`No keys of a bridge can be read in ${folder}, with ${program}. Nothing was changed.`);
    return false;
  }
  const good = text => lineIn(text, program) === line;
  return keep(bridgeEntry, "The key of the bridge is", readFileSync(identity(folder)).toString("hex"), good, print);
}

// `first`: the person says that there is no network yet. It counts only if the
// service knows none either.
export async function make(print, first = false, ask = fetch) {
  if (!existsSync(file(entry))) {
    const there = await exists(ask);
    if (there !== false || !first) {
      const why = there ? `${address} has a network already. New keys would mean a new network for everybody, so none are made.\n` : "";
      print(`${first && there === null ? `${address} gave no clear answer, so it is not known whether there is a network. Run it again later.`
        : why + absent(undefined, entry)}\nNothing was changed.`);
      return false;
    }
  }
  const { privateKey } = generateKeyPairSync("ed25519");
  const text = JSON.stringify({ network: randomBytes(32).toString("hex"),
    signingKey: privateKey.export({ format: "der", type: "pkcs8" }).toString("hex"), memberKey: randomBytes(32).toString("hex") });
  if (!keep(entry, "The keys of the network are", text, parse, print)) return false;
  if (!keep(relayEntry, "The token of the relays is", randomBytes(32).toString("hex"), parseRelay, print)) return false;
  print(`Short name of the keys: ${short(read())}
Make a second copy, on another machine or disk. The entries stay encrypted, so keep a copy of your GPG key too:
    ${copy()}`);
  return true;
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [what, folder, ...more] = process.argv.slice(2);
  const print = line => console.log(line);
  const first = what === "--first-network" && !folder;
  const copies = { "--copy": copyTo, "--copy-bridge": copyBridge }[what];
  const bridge = more.length === 1 && { "--bridge": keepBridge, "--bridge-back": bringBridge }[what];
  const right = !what || first || bridge || (copies && folder && !more.length);
  if (!right) print("Usage: node keys.mjs [--first-network | --copy FOLDER | --bridge FOLDER PROGRAM | --bridge-back FOLDER PROGRAM | --copy-bridge FOLDER]");
  const run = () => bridge ? bridge(folder, more[0], print) : copies ? copies(folder, print) : make(print, first);
  process.exitCode = right && await run() ? 0 : 1;
}
