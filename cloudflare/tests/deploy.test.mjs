// The deployment with the real tool `cf`, against an account in memory.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, readdirSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, test } from "node:test";
import { openAccount } from "./account.mjs";
import { checkValue, short } from "../keys.mjs";
import { settings } from "./runtime.mjs";

const own = mkdtempSync(join(tmpdir(), "deploy-"));
let account, tools;
const keys = { network: settings.NETWORK_ID, signer: settings.SIGNER,
  secrets: { ROSTER_SIGNING_KEY: settings.ROSTER_SIGNING_KEY, MEMBER_KEY: settings.MEMBER_KEY } };
const founder = ["--founder", "423456789012345678"];
const token = "5a".repeat(32);
const commit = "c".repeat(40);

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
// It is built again when the settings are others.
let built = null;
async function run(args, changed = {}) {
  const said = [];
  const io = { ...tools.outside, keys: () => keys, relay: () => undefined, pass: () => null, say: line => said.push(line),
    commit: () => commit, copy: () => "COPY IT", sure: async () => true, answers: async () => true,
    people: async () => ({ all: 3, without: 0 }),
    build(texts) {
      if (built !== JSON.stringify(texts)) {
        execFileSync("node_modules/.bin/cf", ["build"], { stdio: "pipe", env: { ...process.env, ...texts } });
        built = JSON.stringify(texts);
      }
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
  for (const secret of [token, founder[1], ...Object.values(keys.secrets), ...Object.values((await account.look()).texts).filter(t => !t.startsWith("https"))]) {
    assert.ok(!all.includes(secret));
  }
  return { said: said.join("\n"), stopped };
}

// What look.mjs says of the account now, with the real tool.
async function looked() {
  const [{ look }, { run: tool }] = await Promise.all([import("../look.mjs"), import("../live.mjs")]);
  const lines = [];
  const open = look(tool, line => lines.push(line));
  assert.equal(open, 0, lines.join("\n"));
  assert.match(lines.at(-1), /nothing stands out/);
  return lines.join("\n");
}

test("the new service takes the place of the old one, and then its data goes", async () => {
  await start();
  assert.match(await looked(), /Its database: lalia-accounts\n +Its objects: Registration, Recovery\n +Used by nothing else/);
  const { RELAY_TOKEN_SHA256: relays } = (await account.look()).texts;
  assert.match((await run([])).stopped, /--founder YOUR_DISCORD_ID/);
  assert.match((await run([...founder, "--check"])).said, /no way back[\s\S]*Nothing was changed/);
  const asked = [];
  for (const answers of [[], ["copied"]]) {
    const { said, stopped } = await run(founder, { sure: async word => asked.push(word) && answers.includes(word) });
    assert.match(said, /second copy[\s\S]*COPY IT/);
    assert.equal(stopped, "Nothing was changed.");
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

  assert.match(await looked(), /Database of the old service: lalia-accounts\n[\s\S]*Used by nothing else/);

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
  assert.match(await looked(), /Database of the old service: none\n +Its objects: Network\n +Used by nothing else/);
  assert.match((await run(["--delete-old-data"])).said, /Nothing of the old service is left/);
  assert.equal((await run([])).stopped, null);
});

test("an upload replaces only the settings just checked, even when the same version was published again", async () => {
  await start();
  const conflict = async (args, change) => {
    const before = await account.look();
    const { stopped } = await run(args, { sure: async word => {
      if (word !== "copied") await account.change(change);
      return true;
    } });
    assert.deepEqual((await account.look()).changes, []);
    assert.match(stopped, /live.*changed.*Nothing was changed/);
    await account.change(before);
  };
  await conflict(founder, { bindsDatabase: false });
  assert.equal((await run(founder)).stopped, null);
  await account.change({ changes: [] });
  const { number, deployment, texts, secrets } = await account.look();
  const { DISCORD_ROLE_ID, ...missing } = texts;
  await conflict([], { texts: { ...texts, DISCORD_ROLE_ID: "623456789012345678" } });
  await conflict([], { texts: missing });
  await conflict([], { texts: {} });
  await conflict([], { number: number + 1 });
  await conflict([], { deployment: deployment + 1 });
  await conflict(["--delete-old-data"], { secrets: { ...secrets, MORE: "another one" } });
});

test("a new source commit can replace one from the dashboard, but cannot drop a setting", async () => {
  await start();
  assert.equal((await run(founder)).stopped, null);
  const { texts } = await account.look();
  const next = { commit: () => "d".repeat(40) };
  await account.change({ from: "dash", changes: [] });
  const { said, stopped } = await run([], next);
  assert.equal(stopped, null);
  assert.match(said, /Logs and routes are set as in this folder.*Cloudflare page/);
  assert.deepEqual((await account.look()).texts, { ...texts, SOURCE_COMMIT: next.commit() });
  await account.change({ from: "dash", changes: [], texts: { ...texts, MORE: "another one" } });
  assert.match((await run([], next)).stopped, /Nothing was changed/);
  assert.deepEqual((await account.look()).changes, []);
});

test("the relays get their first token, keep it, and can get another one", async () => {
  await start();
  const { RELAY_TOKEN_SHA256, ...texts } = (await account.look()).texts;
  await account.change({ texts });
  assert.match((await run(founder)).stopped, /no token yet. Make it first: node keys.mjs/);
  assert.match((await run(founder, { relay: () => null })).stopped, /Nothing was changed.*relay-token is in pass, but could not be read/);
  assert.deepEqual((await account.look()).changes, []);
  const value = async () => (await account.look()).texts.RELAY_TOKEN_SHA256;
  const first = await run(founder, { relay: () => token });
  assert.match(first.said, /check value of the relays is new[\s\S]*the one of the token in pass/);
  assert.doesNotMatch(first.said, /turn away every device/);
  assert.equal(await value(), checkValue(token));
  for (const relay of [() => token, () => undefined]) {
    assert.match((await run([], { relay })).said, /the same as before/);
    assert.equal(await value(), checkValue(token));
  }
  assert.match((await run([], { relay: () => "5b".repeat(32) })).said, /another one than before/);
  assert.equal(await value(), checkValue("5b".repeat(32)));
});

test("an argument agrees only to what it names", async () => {
  await start();
  const sure = async () => false;
  const words = args => /this agrees: (.*)/.exec(args.said)[1].split(" ");
  const right = words(await run([...founder, "--check"], { sure }));
  assert.deepEqual(right, ["--agree-copied", short(keys), "--agree-deploy", commit]);
  const wrong = [["--agree-copied", short(keys)], ["--agree-deploy", commit], ["--agree-copied", "01234567", ...right.slice(2)],
    [...right.slice(0, 3), "d".repeat(40)], [...right, "--agree-delete", "Recovery"], ["--agree-copied"]];
  for (const args of wrong) assert.match((await run([...founder, ...args], { sure })).stopped, /Nothing was changed|Usage/, args.join(" "));
  assert.deepEqual((await account.look()).changes, []);
  assert.equal((await run([...founder, ...right], { sure })).stopped, null);

  const list = words(await run(["--delete-old-data", "--check"], { sure }));
  assert.deepEqual(list, ["--agree-delete", "Recovery,Registration,lalia-accounts,BETTER_AUTH_SECRET,RECOVERY_SIGNING_KEY"]);
  await account.change({ changes: [] });
  assert.match((await run(["--delete-old-data", ...list], { sure, commit: () => "d".repeat(40) })).stopped, /Another version is live/);
  await account.change({ secrets: { ...(await account.look()).secrets, MORE: "old one" } });
  assert.match((await run(["--delete-old-data", ...list], { sure })).stopped, /this is about .*,MORE\. Nothing was changed/);
  assert.deepEqual((await account.look()).changes, []);
  await account.change({ secrets: Object.fromEntries(Object.entries((await account.look()).secrets).filter(([key]) => key !== "MORE")) });
  assert.match((await run(["--delete-old-data", ...list], { sure })).said, /The data of the old service is deleted/);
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

  for (const [failing, left] of [["DELETE /d1/", /not say that the database is deleted/], ["secrets/RECOVERY", /not say that the secret RECOVERY_SIGNING_KEY is deleted/]]) {
    await account.change({ failing: failing });
    assert.match((await run(["--delete-old-data"])).stopped, left);
  }
  await account.change({ failing: null });
  assert.match((await run(["--delete-old-data"])).said, /The data of the old service is deleted/);
  assert.equal(Object.keys((await account.look()).secrets).length, 3);
});

test("whichever connection closes, before or after the work, the same command ends it", async t => {
  await start();
  const whole = ({ texts, secrets, classes, database }) => ({ texts, secrets, classes, database });
  let cut = 0;
  const quiet = new Set();
  for (const args of [founder, ["--delete-old-data"]]) {
    const from = { ...await account.look(), actions: [] };
    await account.change(from);
    assert.equal((await run(args)).stopped, null);
    const { actions, ...rest } = await account.look();
    const end = whole(rest);
    // One question too, the first of all.
    for (const lost of ["GET /workers/scripts/", ...new Set(actions)]) {
      // Each takes a while, and the test above has some that were not carried out.
      for (const carriedOut of process.env.RUNS ? [false, true] : [true]) {
        await account.change({ ...from, lost, carriedOut });
        const { said, stopped } = await run(args).catch(error => ({ said: "", stopped: `unclear: ${error.constructor.name} ${error.message}` }));
        // `cf` goes on without some answers. Then nothing may be missing.
        if (!/Run the same command (again|once more)|^\s*unclear: Unknown/.test(`${said}\n${stopped}`)) {
          assert.equal(stopped, null);
          assert.deepEqual(whole(await account.look()), end, `${lost} ${carriedOut}`);
          quiet.add(lost);
        }
        await account.change({ lost: null });
        assert.equal((await run(args)).stopped, null, `${lost} ${carriedOut}`);
        assert.deepEqual(whole(await account.look()), end, `${lost} ${carriedOut}`);
        cut++;
      }
    }
  }
  t.diagnostic(`${cut} closed connections, and without a word: ${[...quiet].join(", ")}`);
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
  await stops(founder, /Nothing was changed.*does not have lalia\/network-keys[^]*bring it from there/, { keys: () => undefined });
  await stops(founder, /Nothing was changed.*network-keys is in pass, but could not be read[^]*Do not make a new one\.$/, { keys: () => null });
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

test("before the word it says who is in the live network, by numbers", async () => {
  await start();
  const never = () => assert.fail("there is no network yet");
  assert.equal((await run(founder, { people: never })).stopped, null);
  await account.change({ changes: [] });
  for (const [people, wanted] of [
    [async () => ({ all: 3, without: 2 }), /take the live network\. People: 3\. Without a first device: 2\./],
    [async () => ({ refused: "not_set_up" }), /Nobody has signed in yet\./],
    [async () => ({ refused: "wrong" }), /UNKNOWN: it refused the question \(wrong\)/],
    [async () => { throw new Error("no answer"); }, /UNKNOWN: no answer/],
  ]) {
    let shown = null;
    const said = [];
    const sure = async () => { shown = said.join("\n"); return false; };
    const asked = await run([], { people, sure, say: line => said.push(line) });
    assert.equal(asked.stopped, "Nothing was changed.");
    assert.match(shown, wanted);
    // Another commit than the live one: --check names it, and no live setting may be shown.
    assert.match((await run(["--check"], { people, commit: () => "d".repeat(40) })).said, wanted);
  }
  assert.deepEqual((await account.look()).changes, []);
});

test("what the tool says is shown without the settings", () => {
  assert.equal(tools.hide(`A ("${founder[1]}")\nB ("${settings.NETWORK_ID}")\nC ("https://x")`,
    { A: founder[1], B: settings.NETWORK_ID, C: "https://x" }), 'A ("(hidden)")\nB ("(hidden)")\nC ("https://x")');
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
  assert.match((await run([], { keys: () => undefined })).stopped, /encrypted second copy: bring it from there/);
  assert.match((await run(["--founder", "523456789012345678"])).stopped, /another founder/);
  assert.match((await run([], { keys: () => ({ ...keys, network: "08".repeat(32) }) })).stopped, /Another network is live/);
  await account.change({ others: ["blog"] });
  assert.match((await run(["--delete-old-data"])).stopped, /Something else uses the old data: worker blog/);
  assert.deepEqual((await account.look()).changes, []);
});

test("the log of a deployed service holds no request", () => {
  // Here and not beside the other tests of the service: every build writes to
  // the same folder, and only the tests of one file take turns.
  built = null;
  execFileSync("node_modules/.bin/cf", ["build"], { stdio: "pipe", env: { ...process.env, ...settings } });
  const config = JSON.parse(readFileSync(".cloudflare/output/v1/workers/default/worker.config.json"));
  assert.deepEqual(config.observability, {
    redactQueryString: true, logs: { enabled: true, invocationLogs: false }, traces: { enabled: false },
  });
  assert.equal(config.workersDev, false);
  assert.equal(config.previewUrls, false);
  assert.deepEqual(config.domains, ["auth.example.org"]);
  // A secret has a name there and no value.
  for (const key of ["DISCORD_CLIENT_SECRET", "MEMBER_KEY", "ROSTER_SIGNING_KEY"]) {
    assert.deepEqual(config.env[key], { type: "secret" });
  }
});
