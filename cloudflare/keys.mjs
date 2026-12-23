// Makes the two keys of the network and keeps them in `pass`, the only place
// besides Cloudflare. A lost key means a new network for everybody, so this
// counts only once the entry has been read back and works.
import { spawnSync } from "node:child_process";
import { createHash, createPrivateKey, createPublicKey, generateKeyPairSync, randomBytes, sign, verify } from "node:crypto";
import { existsSync } from "node:fs";
import { homedir } from "node:os";
import { pathToFileURL } from "node:url";

export const entry = "lalia/network-keys";
const file = () => `${process.env.PASSWORD_STORE_DIR || `${homedir()}/.password-store`}/${entry}.gpg`;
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

export function read() {
  if (!existsSync(file())) return null;
  const { status, stdout } = pass(["show", entry]);
  return status === 0 ? parse(stdout) : null;
}

// The command that makes a second copy, as this store is kept.
export function copy() {
  const remotes = pass(["git", "remote"], "");
  return remotes.status === 0 && remotes.stdout.trim() ? "pass git push" : `cp '${file()}' /FOLDER/ON/ANOTHER/DISK/`;
}

export function make(print) {
  if (existsSync(file())) {
    const keys = read();
    print(keys ? `The keys are there already, in pass as ${entry}, and they work. Nothing was changed.`
      : `There is an entry ${entry} in pass, but it could not be read, or holds no keys. Nothing was changed.`);
    return Boolean(keys);
  }
  const { privateKey } = generateKeyPairSync("ed25519");
  const text = JSON.stringify({ network: randomBytes(32).toString("hex"),
    signingKey: privateKey.export({ format: "der", type: "pkcs8" }).toString("hex"), memberKey: randomBytes(32).toString("hex") });
  const saved = pass(["insert", "--multiline", entry], `${text}\n`).status === 0;
  const back = saved ? pass(["show", entry]) : null;
  if (back?.status !== 0 || back.stdout.trim() !== text || !parse(back.stdout)) {
    print(`The keys could not be saved in pass and read back. Nothing uses them, so nothing is lost.`);
    print(existsSync(file()) ? `Remove the entry before you try again: pass rm ${entry}` : "Try again once pass works.");
    return false;
  }
  const sum = createHash("sha256").update(parse(text).signer).digest("hex").slice(0, 8);
  print(`The keys are in pass as ${entry}. They were read back from there, and they work. (Short name: ${sum})`);
  print(`Now make a second copy, on another machine or disk. The entry stays encrypted, so keep a copy of your GPG key too:
    ${copy()}`);
  return true;
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) process.exitCode = make(line => console.log(line)) ? 0 : 1;
