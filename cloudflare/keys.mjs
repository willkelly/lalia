// Makes the two keys of the network and the token of its relays, and keeps them
// in `pass`, the only place besides Cloudflare and the relays. A lost key means a
// new network for everybody, so this counts only once the entry has been read
// back and works.
//   node keys.mjs                  makes what is not there yet
//   node keys.mjs --copy FOLDER    copies both entries, encrypted, to another disk
import { spawnSync } from "node:child_process";
import { createHash, createPrivateKey, createPublicKey, generateKeyPairSync, randomBytes, sign, verify } from "node:crypto";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { basename, join } from "node:path";
import { pathToFileURL } from "node:url";

export const entry = "lalia/network-keys";
export const relayEntry = "lalia/relay-token";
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

const show = what => {
  const { status, stdout } = pass(["show", what]);
  return status === 0 ? stdout : null;
};
export const read = () => existsSync(file(entry)) ? parse(show(entry)) : null;

// What the relays show to the service. Null if it cannot be read, undefined if
// there is none.
export const parseRelay = text => /^[0-9a-f]{64}$/.exec(text?.trim())?.[0] ?? null;
export const readRelay = () => existsSync(file(relayEntry)) ? parseRelay(show(relayEntry)) : undefined;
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
  if (!read() || !readRelay()) {
    print("The keys or the token are not in pass, or cannot be read. Nothing was copied. First: node keys.mjs");
    return false;
  }
  const [here, there] = [on(file(entry)), existsSync(folder) && on(folder)];
  if (!here || !there || here === there) {
    print(here && there ? `${folder} is on the same disk as pass. Is the other disk mounted? Nothing was copied.`
      : `${folder} does not exist, or it cannot be told on which disk it is. Nothing was copied.`);
    return false;
  }
  for (const from of [entry, relayEntry].map(file)) {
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
  print(`Both entries are in ${folder}, on ${there}, the same byte for byte.
Short name of the keys: ${short(read())}`);
  return true;
}

// Saves `text` once, and reads it back. True if a good entry is there.
function keep(entry, what, text, good, print) {
  if (existsSync(file(entry))) {
    const there = Boolean(good(show(entry)));
    print(there ? `${what} there already, in pass as ${entry}. It can be read and has the right form. Nothing was changed.`
      : `There is an entry ${entry} in pass, but it could not be read, or holds something else. Nothing was changed.`);
    return there;
  }
  const saved = pass(["insert", "--multiline", entry], `${text}\n`).status === 0;
  const back = saved ? show(entry) : null;
  if (back?.trim() !== text || !good(back)) {
    print(`${entry} could not be saved in pass and read back. Nothing uses it, so nothing is lost.`);
    print(existsSync(file(entry)) ? `Remove the entry before you try again: pass rm ${entry}` : "Try again once pass works.");
    return false;
  }
  print(`${what} now in pass as ${entry}, and could be read back from there.`);
  return true;
}

export function make(print) {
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
  const right = !what || (what === "--copy" && folder && !more.length);
  if (!right) print("Usage: node keys.mjs [--copy FOLDER]");
  process.exitCode = right && (what ? copyTo(folder, print) : make(print)) ? 0 : 1;
}
