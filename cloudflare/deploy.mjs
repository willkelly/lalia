// Puts this service live, in place of whatever has its name. It takes the
// settings from the version that is live now, and the keys from `pass`.
//
//   node deploy.mjs --founder DISCORD_ID     the first time
//   node deploy.mjs                          later
//   node deploy.mjs --delete-old-data        deletes what the old service kept
//
// With --check it stops before it changes anything at Cloudflare. It asks for a
// typed word before each step that cannot be taken back. Without a terminal an
// argument can say the same, and exactly what it is for:
//   --agree-copied SHORT_NAME   the second copy of the keys with this name
//   --agree-deploy COMMIT       to put this commit live, all 40 characters
//   --agree-delete LIST         to delete exactly this, as --check shows it
import { spawnSync } from "node:child_process";
import { mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { createInterface } from "node:readline/promises";
import { pathToFileURL } from "node:url";
import { isDeepStrictEqual } from "node:util";
import { people, post } from "./founder.mjs";
import { absent, checkValue, copy, entry, read, readRelay, relayEntry, short } from "./keys.mjs";
import { cloudflare, database, elsewhere, environment, folder, installed, list, name, run, signIn, text, tool, Unknown, worker } from "./live.mjs";

const carried = ["PUBLIC_ORIGIN", "DISCORD_CLIENT_ID", "DISCORD_GUILD_ID", "DISCORD_ROLE_ID"];
const own = ["MEMBER_KEY", "ROSTER_SIGNING_KEY"];
const secrets = ["DISCORD_CLIENT_SECRET", ...own];
const discordEntry = "lalia/discord-client-secret";
const usage = "Usage: node deploy.mjs [--founder DISCORD_ID | --delete-old-data] [--discord-secret-from-pass] [--check]\n"
  + "    [--agree-copied SHORT_NAME] [--agree-deploy COMMIT] [--agree-delete LIST]";

// A reason to stop that the person can read as it is.
export class Stop extends Error {}
const need = (value, why) => {
  if (!value) throw new Stop(why);
  return value;
};

export function options(args) {
  const wanted = { founder: null, deleting: false, discordSecret: false, check: false, agreed: {} };
  for (let i = 0; i < args.length; i++) {
    if (args[i] === "--founder" && /^[1-9]\d{16,19}$/.test(args[i + 1])) wanted.founder = args[++i];
    else if (args[i] === "--delete-old-data") wanted.deleting = true;
    else if (args[i] === "--discord-secret-from-pass") wanted.discordSecret = true;
    else if (args[i] === "--check") wanted.check = true;
    else if (/^--agree-(copied|deploy|delete)$/.test(args[i]) && /^[\w,-]+$/.test(args[i + 1])) {
      wanted.agreed[args[i].slice("--agree-".length)] = args[++i];
    }
    else throw new Stop(usage);
  }
  need(!(wanted.deleting && (wanted.founder || wanted.discordSecret)), usage);
  return wanted;
}

// What is live, as far as it matters here.
function now(cf) {
  const { ask, only } = cloudflare(cf, () => {});
  const objects = list(ask("objects")).filter(o => o.script === worker);
  const secrets = list(ask("secrets")).map(s => name(s.name));
  // Read the deployment and its bindings last, as close to the upload as possible.
  const version = only();
  const bindings = new Map(version.bindings.map(b => [b.name, b]));
  need(bindings.size === version.bindings.length, "The live version has two bindings with the same name. Nothing was changed.");
  const texts = Object.fromEntries(version.bindings.filter(b => b.type === "plain_text").map(b => [b.name, text(b.text)]));
  return {
    id: version.id, texts, secrets, classes: objects.map(o => name(o.class)),
    // The same version can be put live again. `only` already read this list.
    snapshot: { version: version.id, deployments: new Set(ask("deployments", worker).deployments.map(d => text(d.id))),
      bindings, secrets: new Set(secrets), objects: new Map(objects.map(o => [o.class, text(o.id)])) },
  };
}

// `cf deploy --force` can also drop settings that we never asked to change.
// Only the first deployment replaces the bindings of the old service.
function replacing(live, settings) {
  const first = !live.texts.NETWORK_ID;
  const retired = { AUTH_DB: "d1", SOURCE: "assets", EMAIL: "send_email", DISCORD_ADMISSION: "plain_text",
    RECOVERY_SERVICE: "plain_text", GOOGLE_CLIENT_ID: "plain_text", RESET_FROM: "plain_text" };
  const { bindings } = live.snapshot;
  const expected = ({ name, type, text }) => {
    if (Object.hasOwn(settings, name)) return type === "plain_text"
      && (name === "SOURCE_COMMIT" || name === "RELAY_TOKEN_SHA256" || text === settings[name]);
    if (name === "AUTH_BURST") return type === "ratelimit";
    if (name === "RELEASES") return type === "r2_bucket";
    if (type === "secret_text") return live.secrets.includes(name);
    return first && retired[name] === type;
  };
  const expectedSecret = key => {
    if (bindings.has(key)) return bindings.get(key).type === "secret_text";
    // Unused secrets of the old service can outlive their bindings.
    return !secrets.includes(key) && !Object.hasOwn(settings, key) && key !== "AUTH_BURST" && key !== "RELEASES";
  };
  const network = live.classes.includes("Network");
  const complete = first ? !network && !live.texts.SIGNER && !live.texts.FOUNDER_DISCORD_ID
    : network && live.texts.FOUNDER_DISCORD_ID;
  need(complete && [...bindings.values()].every(expected) && live.secrets.every(expectedSecret),
    "The live bindings are not what this deployment expects. Run node look.mjs. Nothing was changed.");
}

// The settings of the next version, all out of the live one, the keys and the
// one ID that nobody else knows.
export function settle(live, keys, relay, { founder, discordSecret, deleting }) {
  const settings = {};
  for (const key of carried) {
    settings[key] = need(live.texts[key], `The live version has no ${key}. Run node look.mjs, and do not go on before that is clear.`);
  }
  need(relay !== null, `Nothing was changed. ${absent(relay, relayEntry)}`);
  settings.RELAY_TOKEN_SHA256 = relay ? checkValue(relay) : need(live.texts.RELAY_TOKEN_SHA256,
    "The relays have no token yet. Make it first: node keys.mjs");
  const { NETWORK_ID, SIGNER, FOUNDER_DISCORD_ID } = live.texts;
  need(!deleting || NETWORK_ID, "The old service is still live. First put the new one live: node deploy.mjs --founder YOUR_DISCORD_ID");
  need(!NETWORK_ID || (NETWORK_ID === keys.network && SIGNER === keys.signer),
    `Another network is live than the one whose keys are in pass as ${entry}. Nothing was changed.`);
  need(!founder || !FOUNDER_DISCORD_ID || founder === FOUNDER_DISCORD_ID,
    "The live network has another founder, and that cannot change. Nothing was changed.");
  settings.FOUNDER_DISCORD_ID = need(FOUNDER_DISCORD_ID ?? founder,
    "Say once who makes the network: node deploy.mjs --founder YOUR_DISCORD_ID");
  Object.assign(settings, { NETWORK_ID: keys.network, SIGNER: keys.signer });
  need(live.secrets.includes("DISCORD_CLIENT_SECRET") || discordSecret, `The Discord secret is not at Cloudflare any more. Make a new one at \
https://discord.com/developers/applications (your application, OAuth2, Reset Secret), save it with
    pass insert ${discordEntry}
and then add --discord-secret-from-pass to this command.`);
  const old = live.classes.filter(c => c !== "Network").sort();
  need(old.every(c => c === "Registration" || c === "Recovery"), "The live service has objects that this one does not know.");
  return { settings, old };
}

// What was built must be what was meant, before anything is sent.
export function verify(built, settings, old, deleting) {
  const texts = Object.fromEntries(Object.entries(built.env).filter(([, b]) => b.type === "text").map(([key, b]) => [key, b.value]));
  const object = { type: "durable-object", storage: "sqlite" };
  const gone = { type: "durable-object", state: "deleted" };
  need(built.name === worker && built.workersDev === false && built.previewUrls === false
    && isDeepStrictEqual(built.domains, [new URL(settings.PUBLIC_ORIGIN).hostname])
    && !("route" in built) && !("routes" in built) && !("triggers" in built)
    && isDeepStrictEqual(texts, settings)
    && isDeepStrictEqual(Object.keys(built.env).filter(key => built.env[key].type === "secret").sort(), secrets)
    && isDeepStrictEqual(built.exports, { Network: object, ...Object.fromEntries(old.map(c => [c, deleting ? gone : object])) }),
  "What was built is not what was meant. Nothing was changed.");
}

// What these rules, just built, find in the network that is live. They have to
// take its roster. Whoever has no first device has no confirmed one either.
async function known(io, keys) {
  let found;
  try {
    found = await io.people(keys);
  } catch (error) {
    return `The people of the live network are UNKNOWN: ${error.message}`;
  }
  if (found.refused) return found.refused === "not_set_up" ? "Nobody has signed in yet."
    : `The people of the live network are UNKNOWN: it refused the question (${found.refused}).`;
  return `These rules take the live network. People: ${found.all}. Without a first device: ${found.without}.`;
}

// Shown before anything of the old service is deleted, and what does it.
function leftovers(cf, live, old) {
  const { ask, oldDatabase, usersOf } = cloudflare(cf, () => {});
  const objects = list(ask("objects")).filter(o => o.script === worker && old.includes(o.class));
  const data = oldDatabase();
  const users = usersOf(new Set([...objects.map(o => text(o.id)), ...data ? [data] : []]));
  need(!users.length, `Something else uses the old data: ${users.join(", ")}. Nothing was deleted.`);
  return { database: data, secrets: live.secrets.filter(s => !secrets.includes(s)) };
}

// `io` is everything outside: cf reads, act changes, build, keys, pass, say, sure.
export async function deploy(args, io) {
  const wanted = options(args);
  const files = io.files().filter(f => /^\.(env|dev\.vars)/.test(f));
  need(!files.length, `The Cloudflare tool would take its account from ${files.join(" and ")} in this folder. Move that away first. Nothing was changed.`);
  const keys = io.keys();
  need(keys, `Nothing was changed. ${absent(keys, entry)}`);
  const live = now(io.cf);
  const { settings, old } = settle(live, keys, io.relay(), wanted);
  settings.SOURCE_COMMIT = io.commit();
  replacing(live, settings);
  need(!wanted.deleting || live.texts.SOURCE_COMMIT === settings.SOURCE_COMMIT,
    "Another version is live than the one in this folder. First put this one live: node deploy.mjs");
  const sameRelays = live.texts.RELAY_TOKEN_SHA256 === settings.RELAY_TOKEN_SHA256;
  const rest = wanted.deleting ? leftovers(io.cf, live, old) : null;
  const variables = { ...settings, OLD_CLASSES: old.join(","), DELETE_OLD_CLASSES: wanted.deleting ? "yes" : "no" };
  const built = io.build(variables);
  verify(built, settings, old, wanted.deleting);
  io.say(`Checked: ${worker} at ${settings.PUBLIC_ORIGIN}, with the settings of the live version.`);
  if (live.texts.NETWORK_ID && !rest) io.say(await known(io, keys));
  // What each argument has to name.
  const exact = { copied: short(keys), deploy: settings.SOURCE_COMMIT,
    delete: rest && [...old, ...rest.database ? [database] : [], ...rest.secrets].join(",") };
  const words = [...!live.texts.NETWORK_ID ? ["copied"] : [], rest ? "delete" : "deploy"];
  for (const [word, given] of Object.entries(wanted.agreed)) {
    need(words.includes(word), `--agree-${word} has no use here. Nothing was changed.`);
    need(given === exact[word], `--agree-${word} is about ${given}, but this is about ${exact[word]}. Nothing was changed.`);
  }
  const agree = async word => need(word in wanted.agreed || await io.sure(word), "Nothing was changed.");
  if (rest) {
    const all = [...old.map(c => `the objects ${c} of ${worker}`), ...rest.database ? [`the database ${database}`] : [],
      ...rest.secrets.map(s => `the secret ${s} of ${worker}`)];
    if (!all.length) return io.say("Nothing of the old service is left.");
    io.say(`This deletes for good, and nothing else:\n${all.map(line => `    ${line}`).join("\n")}`);
  } else if (!live.texts.NETWORK_ID) {
    io.say(`This replaces the old service. There is no way back to it afterwards.`);
    if (sameRelays) io.say("From the moment you make the new network, your relays turn away every device of the old one.");
  }
  if (!sameRelays) {
    io.say(`The check value of the relays is ${live.texts.RELAY_TOKEN_SHA256 ? "another one than before" : "new"}. Until they are set up with the
token in pass (deploy/relay/README.md), they do not let in devices that they do not know yet.`);
  }
  if (!rest || old.length) {
    io.say("Logs and routes are set as in this folder, even if somebody changed them on the Cloudflare page.");
  }
  if (wanted.check) {
    io.say(`Without a terminal, this agrees: ${words.map(word => `--agree-${word} ${exact[word]}`).join(" ")}`);
    return io.say("Only checked. Nothing was changed.");
  }
  if (!live.texts.NETWORK_ID) {
    io.say(`From now on the network depends on the keys in pass. They need a second copy, on another machine or disk, and so does
the GPG key that opens them. To copy the entries, still encrypted:
    ${io.copy()}`);
    await agree("copied");
  }
  await agree(rest ? "delete" : "deploy");

  let sent = null;
  if (!rest || old.length) {
    // A key goes there once. The old service may have had others by these names.
    const missing = own.filter(s => !live.texts.NETWORK_ID || !live.secrets.includes(s));
    sent = { ...Object.fromEntries(missing.map(s => [s, keys.secrets[s]])), ...wanted.discordSecret && { DISCORD_CLIENT_SECRET: need(io.pass(discordEntry),
      `There is no ${discordEntry} in pass, or it could not be read. Nothing was changed.`) } };
  }
  // The build, the questions and even opening pass can take a while. Use a
  // fresh set of answers, including when only the last deletions are left.
  // Another deployment can still land between this last check and the upload.
  need((!rest || isDeepStrictEqual(leftovers(io.cf, live, old), rest))
    && isDeepStrictEqual(now(io.cf).snapshot, live.snapshot),
  "The live deployment or its settings changed. Run node look.mjs. Nothing was changed.");
  if (sent) {
    const worked = io.upload(sent, variables);
    let after;
    try {
      after = now(io.cf);
    } catch {
      throw new Stop("Cloudflare does not say what is live now. Run the same command again: it looks first, and can be repeated.");
    }
    if (after.id === live.id) {
      throw new Stop("The upload did not work. What was live is still live, unchanged. Run the same command again.");
    }
    need(isDeepStrictEqual(after.texts, settings) && secrets.every(s => after.secrets.includes(s)) && after.classes.includes("Network"),
      "A new version is live, but not as it was meant. Run the same command again.");
    need(!wanted.deleting || !after.classes.some(c => old.includes(c)),
      "The new version is live, but the old objects are still there. Run the same command again.");
    io.say(`Live. The relays' check value is ${sameRelays ? "the same as before" : "the one of the token in pass"}, and the three secrets are there.`);
    if (!worked) return io.say("But the tool reported an error after that, see above. Run the same command once more.");
  }
  if (rest) {
    if (rest.database) need(io.act(["d1", "delete", rest.database, "--force"]), "Cloudflare did not say that the database is deleted. Run the same command again: it looks first.");
    for (const secret of rest.secrets) {
      need(io.act(["workers", "secrets", "delete", secret, `--worker=${worker}`, "--force"]),
        `Cloudflare did not say that the secret ${secret} is deleted. Run the same command again: it looks first.`);
    }
    return io.say("The data of the old service is deleted.");
  }
  io.say(await io.answers(settings.PUBLIC_ORIGIN) ? `It answers at ${settings.PUBLIC_ORIGIN}. Now sign in from Lalia.`
    : `It does not answer yet at ${settings.PUBLIC_ORIGIN}. Open that address in a moment: it must say "Lalia is a chat between friends."`);
}

const git = args => spawnSync("git", args, { cwd: folder, encoding: "utf8" });

// What a command said, without the settings: one of them is the ID of a person,
// and this may go into a log.
export const hide = (said, variables) => Object.values(variables).filter(value => /^\d{17,20}$|^[0-9a-f]{64}$/.test(value))
  .reduce((rest, value) => rest.replaceAll(value, "(hidden)"), said);

function hiding(variables, command, args, options) {
  const { status, stdout, stderr } = spawnSync(command, args, { ...options, encoding: "utf8", maxBuffer: 2 ** 26,
    stdio: ["inherit", "pipe", "pipe"] });
  const said = hide(`${stdout ?? ""}${stderr ?? ""}`, variables);
  if (said) console.log(said.trimEnd());
  return status === 0;
}

export const outside = {
  cf: run,
  keys: read,
  relay: readRelay,
  copy,
  commit: () => need(git(["rev-parse", "HEAD"]).stdout?.trim(), "This folder is not a checkout of Lalia. Nothing was changed."),
  say: line => console.log(line),
  act: args => hiding({}, tool, args, { cwd: elsewhere, env: environment }),
  pass(what) {
    const { status, stdout } = spawnSync("pass", ["show", what], { encoding: "utf8", stdio: ["inherit", "pipe", "inherit"] });
    return status === 0 ? stdout.split("\n")[0] : null;
  },
  build(variables) {
    const changes = git(["status", "--porcelain", "--", ".", "../backend", "../tool", "../Cargo.toml", "../Cargo.lock",
      "../channels.scm", "../manifest.scm"]);
    need(changes.status === 0 && !changes.stdout, "This folder has changes that are not committed. Nothing was changed.");
    console.log(`Building ${git(["log", "-1", "--format=%h %s"]).stdout.trim()}`);
    const step = (command, args) => need(hiding(variables, command, args, { cwd: folder, env: { ...environment, ...variables } }),
      "The build failed. Nothing was changed.");
    step("../tool/service-rules", []);
    step(tool, ["build"]);
    return JSON.parse(readFileSync(`${folder}.cloudflare/output/v1/workers/default/worker.config.json`));
  },
  async sure(word) {
    if (!process.stdin.isTTY) return false;
    const lines = createInterface({ input: process.stdin, output: process.stdout });
    const answer = await lines.question(`Type ${word} to go on: `);
    lines.close();
    return answer.trim() === word;
  },
  files: () => readdirSync(folder),
  // Secrets are in a file only while the tool runs, in the user's runtime
  // folder, which is in memory, and only this user can read it.
  upload(sent, variables) {
    const send = more => hiding(variables, tool, ["deploy", "--prebuilt", "--force", ...more],
      { cwd: folder, env: { ...environment, ...variables } });
    if (!Object.keys(sent).length) return send([]);
    const runtime = need(process.env.XDG_RUNTIME_DIR,
      "XDG_RUNTIME_DIR is not set, so there is no safe place for the keys. Run this in an ordinary session. Nothing was changed.");
    // These may end the tool. This goes on, to remove the file and to look.
    const signals = ["SIGINT", "SIGTERM", "SIGHUP"];
    const wait = () => {};
    signals.forEach(s => process.on(s, wait));
    let place;
    try {
      place = mkdtempSync(join(runtime, "lalia-"));
      const file = join(place, "secrets.json");
      writeFileSync(file, JSON.stringify(sent), { mode: 0o600, flag: "wx" });
      return send(["--secrets-file", file]);
    } finally {
      try {
        if (place) rmSync(place, { recursive: true });
      } catch {
        console.log(`THE KEYS ARE STILL IN A FILE. Delete it now: rm -r '${place}'`);
      }
      signals.forEach(s => process.off(s, wait));
    }
  },
  people: keys => people(keys, new WebAssembly.Module(readFileSync(`${folder}rules.wasm`)), post),
  async answers(origin) {
    try {
      const reply = await fetch(origin);
      return reply.ok && (await reply.text()).includes("Lalia is a chat between friends.");
    } catch {
      return false;
    }
  },
};

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  if (!installed()) process.exit(1);
  try {
    await deploy(process.argv.slice(2), outside);
  } catch (error) {
    console.log(error instanceof Stop ? error.message
      : error instanceof Unknown ? `Cloudflare's answer is unclear: ${error.message}. Nothing was changed. ${error.way ?? `Is the tool signed in? ${signIn}`}`
        : `This was not expected: ${error.message}\nnode look.mjs says what is live now. After that, run the same command again.`);
    process.exitCode = 1;
  }
}
