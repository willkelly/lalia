// The deployment with the real tool `cf`, against an account in memory.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, readdirSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, test } from "node:test";
import { openAccount } from "./account.mjs";
import { settings } from "./runtime.mjs";

const own = mkdtempSync(join(tmpdir(), "deploy-"));
let account, tools;
const keys = { network: settings.NETWORK_ID, signer: settings.SIGNER,
  secrets: { ROSTER_SIGNING_KEY: settings.ROSTER_SIGNING_KEY, MEMBER_KEY: settings.MEMBER_KEY } };
const founder = ["--founder", "423456789012345678"];

// Set before the module that reads it is loaded.
Object.assign(process.env, { HOME: own, XDG_CONFIG_HOME: own, XDG_RUNTIME_DIR: own, CLOUDFLARE_API_TOKEN: "synthetic",
  CLOUDFLARE_ACCOUNT_ID: "0123456789abcdef0123456789abcdef" });
before(async () => { tools = await import("../deploy.mjs"); });
after(() => rmSync(own, { recursive: true }));

async function start() {
  await account?.close();
  account = await openAccount();
  // The tool gets its environment from this object.
  const { environment } = await import("../live.mjs");
  environment.CLOUDFLARE_API_BASE_URL = account.api;
}
after(() => account.close());

// Everything as the owner runs it, but the keys, the checkout and the answers.
async function run(args, changed = {}) {
  const said = [];
  const io = { ...tools.outside, keys: () => keys, pass: () => null, say: line => said.push(line),
    commit: () => "c".repeat(40), copy: () => "COPY IT", sure: async () => true, answers: async () => true,
    build(texts) {
      execFileSync("node_modules/.bin/cf", ["build"], { stdio: "pipe", env: { ...process.env, ...texts } });
      return JSON.parse(readFileSync(".cloudflare/output/v1/workers/default/worker.config.json"));
    }, ...changed };
  let stopped = null;
  try {
    await tools.deploy(args, io);
  } catch (error) {
    if (!(error instanceof tools.Stop)) throw error;
    stopped = error.message;
  }
  // No key is left in a file.
  assert.deepEqual(readdirSync(own).filter(f => f.startsWith("lalia-")), []);
  const all = `${said.join("\n")}\n${stopped}`;
  for (const secret of [...Object.values(keys.secrets), ...Object.values((await account.look()).texts).filter(t => !t.startsWith("https"))]) {
    assert.ok(!all.includes(secret));
  }
  return { said: said.join("\n"), stopped };
}

test("the new service takes the place of the old one, and then its data goes", async () => {
  await start();
  const { RELAY_TOKEN_SHA256: relays } = (await account.look()).texts;
  assert.match((await run([])).stopped, /--founder YOUR_DISCORD_ID/);
  assert.match((await run([...founder, "--check"])).said, /no way back[\s\S]*Nothing was changed/);
  const asked = [];
  for (const answers of [[], ["copied"]]) {
    const { said } = await run(founder, { sure: async word => asked.push(word) && answers.includes(word) });
    assert.match(said, /second copy[\s\S]*COPY IT[\s\S]*Nothing was changed/);
  }
  assert.deepEqual(asked, ["copied", "copied", "deploy"]);
  assert.match((await run(["--delete-old-data"])).stopped, /The old service is still live/);
  assert.deepEqual((await account.look()).changes, []);

  assert.match((await run(founder)).said, /It answers at https:\/\/auth.example.org/);
  let now = await account.look();
  assert.equal(now.texts.RELAY_TOKEN_SHA256, relays);
  assert.equal(now.texts.FOUNDER_DISCORD_ID, founder[1]);
  assert.equal(now.secrets.DISCORD_CLIENT_SECRET, "old one");
  assert.equal(now.secrets.MEMBER_KEY, settings.MEMBER_KEY);
  assert.deepEqual(now.classes.sort(), ["Network", "Recovery", "Registration"]);
  assert.ok(now.database, "the first step deletes nothing");
  assert.equal(Object.keys(now.secrets).length, 5);

  // Again, from what is live now. A key goes there only if it is missing.
  const sent = [];
  const upload = (secrets, texts) => sent.push(Object.keys(secrets)) && tools.outside.upload(secrets, texts);
  assert.equal((await run([], { upload })).stopped, null);
  const { ROSTER_SIGNING_KEY, ...others } = now.secrets;
  await account.change({ secrets: others });
  assert.equal((await run([], { upload })).stopped, null);
  assert.deepEqual(sent, [[], ["ROSTER_SIGNING_KEY"]]);
  assert.deepEqual((await account.look()).secrets, now.secrets);
  assert.equal((await account.look()).texts.FOUNDER_DISCORD_ID, founder[1]);

  const { said } = await run(["--delete-old-data"]);
  assert.deepEqual(/nothing else:\n([\s\S]*?)\n(?! )/.exec(said)[1].split("\n").map(line => line.trim()), [
    "the objects Recovery of lalia-registration", "the objects Registration of lalia-registration",
    "the database lalia-accounts", "the secret BETTER_AUTH_SECRET of lalia-registration",
    "the secret RECOVERY_SIGNING_KEY of lalia-registration"]);
  now = await account.look();
  assert.deepEqual(now.classes, ["Network"]);
  assert.equal(now.database, false);
  assert.deepEqual(Object.keys(now.secrets).sort(), ["DISCORD_CLIENT_SECRET", "MEMBER_KEY", "ROSTER_SIGNING_KEY"]);
  assert.match((await run(["--delete-old-data"])).said, /Nothing of the old service is left/);
  assert.equal((await run([])).stopped, null);
});

test("wherever it fails, it says what is live, and the same command goes on", async () => {
  await start();
  await account.change({ failing: `PUT /workers/scripts/lalia-registration` });
  assert.match((await run(founder)).stopped, /still live, unchanged. Run the same command again/);
  assert.equal((await account.look()).number, 41);
  // Live, but the tool could not finish.
  await account.change({ failing: "/subdomain" });
  assert.match((await run(founder)).said, /Live\.[\s\S]*Run the same command once more/);
  await account.change({ failing: null });
  assert.equal((await run([])).stopped, null);

  for (const [failing, left] of [["DELETE /d1/", /database is still there/], ["secrets/RECOVERY", /RECOVERY_SIGNING_KEY is still there/]]) {
    await account.change({ failing: failing });
    assert.match((await run(["--delete-old-data"])).stopped, left);
  }
  await account.change({ failing: null });
  assert.match((await run(["--delete-old-data"])).said, /The data of the old service is deleted/);
  assert.equal(Object.keys((await account.look()).secrets).length, 3);
});

test("it stops before anything that cannot be right", async () => {
  await start();
  const stops = async (args, why, changed) => {
    assert.match((await run(args, changed)).stopped, why);
    assert.deepEqual((await account.look()).changes, []);
  };
  await stops(["--founder", "me"], /Usage/);
  await stops(["--founder"], /Usage/);
  await stops(["--delete-old-data", ...founder], /Usage/);
  await stops(founder, /node keys.mjs/, { keys: () => null });
  for (const file of [".env", ".env.local", ".dev.vars"]) await stops(founder, /Move that away/, { files: () => ["look.mjs", file] });
  delete process.env.XDG_RUNTIME_DIR;
  await stops(founder, /no safe place for the keys/);
  process.env.XDG_RUNTIME_DIR = own;
  await stops(founder, /not what was meant/, { build: () => ({ name: "lalia-registration", env: {} }) });
  await account.change({ secrets: { BETTER_AUTH_SECRET: "old one" } });
  await stops(founder, /pass insert lalia\/discord-client-secret/);
  await stops([...founder, "--discord-secret-from-pass"], /There is no lalia\/discord-client-secret in pass/);
  await account.change({ texts: { PUBLIC_ORIGIN: "https://auth.example.org" }, secrets: { DISCORD_CLIENT_SECRET: "old one" } });
  await stops(founder, /has no DISCORD_CLIENT_ID/);
});

test("a new Discord secret comes from pass", async () => {
  await start();
  await account.change({ secrets: { BETTER_AUTH_SECRET: "old one" } });
  assert.equal((await run([...founder, "--discord-secret-from-pass"], { pass: () => "new one" })).stopped, null);
  assert.equal((await account.look()).secrets.DISCORD_CLIENT_SECRET, "new one");
});

test("another network, another founder or another user of the data is left alone", async () => {
  await start();
  await run(founder);
  await account.change({ changes: [] });
  assert.match((await run(["--founder", "523456789012345678"])).stopped, /another founder/);
  assert.match((await run([], { keys: () => ({ ...keys, network: "08".repeat(32) }) })).stopped, /Another network is live/);
  await account.change({ others: ["blog"] });
  assert.match((await run(["--delete-old-data"])).stopped, /Something else uses the old data: worker blog/);
  assert.deepEqual((await account.look()).changes, []);
});
