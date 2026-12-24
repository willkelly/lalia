// Sets up one of the two relays with ansible, or brings back what ran there
// before. The token comes from `pass`. It is in a file only while ansible runs,
// in the user's runtime folder, which is in memory and which only that user can
// read. README.md has the order.
//   node setup.mjs relay1.wilk.dev --binary FILE --sha256 SUM [--check]
//   node setup.mjs relay1.wilk.dev --back [--check]
import { spawnSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { readRelay, relayEntry } from "../../cloudflare/keys.mjs";

const hosts = ["relay1.wilk.dev", "relay2.wilk.dev"];
const service = "https://auth.wilk.dev/relay-auth";
const folder = fileURLToPath(new URL(".", import.meta.url));
const usage = "Usage: node setup.mjs relay1.wilk.dev|relay2.wilk.dev (--binary FILE --sha256 SUM | --back) [--check]";
export class Stop extends Error {}
const need = (value, why) => {
  if (!value) throw new Stop(why);
  return value;
};

export function options([host, ...args]) {
  need(hosts.includes(host), usage);
  const wanted = { host, back: false, check: false };
  while (args.length) {
    const next = args.shift();
    if (next === "--back") wanted.back = true;
    else if (next === "--check") wanted.check = true;
    else if (next === "--binary" && args.length) wanted.binary = resolve(args.shift());
    else if (next === "--sha256" && /^[0-9a-f]{64}$/.test(args[0])) wanted.sha256 = args.shift();
    else throw new Stop(usage);
  }
  need(wanted.back ? !wanted.binary && !wanted.sha256 : wanted.binary && wanted.sha256, usage);
  return wanted;
}

// A relay whose service does not know the token turns every device away. So the
// service is asked first, about a device that nobody has.
export async function known(token, ask = fetch) {
  const device = randomBytes(32).toString("hex");
  let reply, said;
  try {
    reply = await ask(service, { method: "POST", redirect: "manual", signal: AbortSignal.timeout(10_000),
      headers: { "X-Iroh-Endpoint-Id": device, Authorization: `Bearer ${token}` } });
    said = await reply.text();
  } catch (error) {
    throw new Stop(`${service} does not answer (${error.cause?.code ?? error.name}). Nothing was changed. Run the same command again.`);
  }
  if (reply.status === 403 && said === "false" && reply.headers.get("X-Lalia-Endpoint") === device) return "network";
  // It looks at the token first, and then finds no roster.
  if (reply.status === 503) return "empty";
  throw new Stop(`${service} does not know this token (answer ${reply.status}). First put the service live: node deploy.mjs. Nothing was changed.`);
}

export function inventory({ binary, sha256 }, token) {
  const vars = binary ? { relay_binary: binary, relay_sha256: sha256, relay_qad: true, relay_http_token: token } : {};
  // Every YAML reader takes JSON.
  return JSON.stringify({ relays: { hosts: Object.fromEntries(hosts.map(host => [host, {}])), vars } });
}

export async function setup(args, io) {
  const wanted = options(args);
  let token = null;
  if (!wanted.back) {
    token = need(io.token(), `There is no token of the relays in pass as ${relayEntry}, or it cannot be read. Make it: node keys.mjs in cloudflare/. Nothing was changed.`);
    io.say(await known(token, io.fetch) === "network" ? "The service knows this token, and has a network."
      : "The service knows this token. It has no network yet, or is out of order: until somebody has signed in, this relay lets nobody in.");
  }
  const worked = io.ansible([wanted.back ? "back.yml" : "install.yml", "--limit", wanted.host, ...wanted.check ? ["--check"] : []],
    inventory(wanted, token));
  need(worked || !wanted.check, `The check of ${wanted.host} stopped, see above. Nothing was changed.`);
  need(worked, `${wanted.host} is not finished, see above. Run the same command again, or bring back what ran before:\n    node setup.mjs ${wanted.host} --back`);
  io.say(wanted.check ? "Only checked. Nothing was changed."
    : wanted.back ? `${wanted.host} runs what it ran before.` : `${wanted.host} asks the service now.`);
}

export const outside = {
  token: readRelay,
  fetch,
  say: line => console.log(line),
  ansible(args, text) {
    const runtime = need(process.env.XDG_RUNTIME_DIR,
      "XDG_RUNTIME_DIR is not set, so there is no safe place for the token. Run this in an ordinary session. Nothing was changed.");
    // These may end ansible. This goes on, to remove the file.
    const signals = ["SIGINT", "SIGTERM", "SIGHUP"];
    const wait = () => {};
    signals.forEach(s => process.on(s, wait));
    const place = mkdtempSync(join(runtime, "lalia-relay-"));
    try {
      const file = join(place, "inventory.yml");
      writeFileSync(file, text, { mode: 0o600, flag: "wx" });
      const { status, error } = spawnSync("ansible-playbook", ["-i", file, ...args], { cwd: folder, stdio: "inherit",
        env: { ...process.env, ANSIBLE_LOCAL_TEMP: join(place, "ansible"), ANSIBLE_NOCOWS: "1" } });
      need(error?.code !== "ENOENT", "ansible-playbook is not there. Start this in: guix shell node ansible-core openssh. Nothing was changed.");
      return status === 0;
    } finally {
      try {
        rmSync(place, { recursive: true });
      } catch {
        console.log(`THE TOKEN IS STILL IN A FILE. Delete it now: rm -r '${place}'`);
      }
      signals.forEach(s => process.off(s, wait));
    }
  },
};

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    await setup(process.argv.slice(2), outside);
  } catch (error) {
    if (!(error instanceof Stop)) throw error;
    console.log(error.message);
    process.exitCode = 1;
  }
}
