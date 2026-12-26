import assert from "node:assert/strict";
import test from "node:test";
import { look } from "./look.mjs";

// Made-up answers of the tool. Every ID and address below must stay hidden.
const id = n => String(n).repeat(8) + "-1111-4111-8111-" + String(n).repeat(12);
const hex = n => String(n).repeat(32);
const secret = name => ({ name, type: "secret_text" });
const plain = name => ({ name, type: "plain_text", text: "987654321098765432" });
const deployed = (...versions) => ({ deployments: [{
  id: id(9), created_on: "2026-12-18T10:00:00Z", author_email: "someone@example.org",
  versions: versions.map(v => ({ version_id: v, percentage: 100 / versions.length })),
}, { created_on: "2026-12-01T10:00:00Z", versions: [{ version_id: id(8), percentage: 100 }] }].reverse() });
const version = (n, bindings) => ({ id: id(n), number: 40 + n, created_on: "2026-12-18T09:59:00Z", bindings });
const refs = extra => ({ domains: [], durable_objects: [], queues: [], workers: [],
  dispatch_namespace_outbounds: [], ...extra });

const account = () => ({
  "workers get lalia-registration": { id: hex(1), name: "lalia-registration", subdomain: { enabled: false },
    references: refs({ domains: [{ id: hex(2), hostname: "auth.example.org", zone_name: "example.org" }],
      durable_objects: [{ namespace_id: hex(3), worker_name: "lalia-registration" }] }) },
  "workers secrets list --worker=lalia-registration": [secret("BETTER_AUTH_SECRET"), secret("DISCORD_CLIENT_SECRET")],
  "workers list --per-page 100": [{ name: "lalia-registration" }, { name: "blog" }],
  "workers deployments list --per-page 100 --worker=lalia-registration": deployed(id(1)),
  "workers deployments list --per-page 100 --worker=blog": deployed(id(2)),
  [`workers versions get ${id(1)} --worker=lalia-registration`]: version(1, [
    secret("BETTER_AUTH_SECRET"), secret("DISCORD_CLIENT_SECRET"), plain("RELAY_TOKEN_SHA256"), plain("PUBLIC_ORIGIN"),
    plain("DISCORD_CLIENT_ID"), plain("DISCORD_GUILD_ID"), plain("DISCORD_ROLE_ID"),
    { name: "AUTH_DB", type: "d1", database_id: id(3), id: id(3) }, { name: "SOURCE", type: "assets" },
  ]),
  [`workers versions get ${id(2)} --worker=blog`]: version(2, [{ name: "DB", type: "d1", database_id: id(4) }]),
  "durable-objects namespaces list --per-page 1000": [
    { id: hex(3), name: "x", class: "Registration", script: "lalia-registration", use_sqlite: true },
    { id: hex(4), name: "y", class: "Counter", script: "blog", use_sqlite: true }],
  "d1 list --per-page 1000": [{ uuid: id(3), name: "lalia-accounts" }, { uuid: id(4), name: "blog" }],
  "pages list": [{ name: "site", deployment_configs: { production: { d1_databases: { DB: { id: id(4) } } }, preview: {} } }],
});

// The same after the first step of the deployment: the service with a network is
// live and has no database, and all that the old one had is still there.
const replaced = () => {
  const answers = account();
  const ours = answers[`workers versions get ${id(1)} --worker=lalia-registration`];
  ours.bindings = [...ours.bindings.filter(b => !["d1", "assets"].includes(b.type) && b.name !== "BETTER_AUTH_SECRET"),
    secret("MEMBER_KEY"), secret("ROSTER_SIGNING_KEY"), plain("NETWORK_ID"), plain("SIGNER"), plain("FOUNDER_DISCORD_ID"),
    plain("SOURCE_COMMIT"), { name: "AUTH_BURST", type: "ratelimit" }];
  answers["workers secrets list --worker=lalia-registration"].push(secret("MEMBER_KEY"), secret("ROSTER_SIGNING_KEY"));
  answers["durable-objects namespaces list --per-page 1000"].push(
    { id: hex(6), name: "z", class: "Network", script: "lalia-registration", use_sqlite: true });
  return answers;
};
// And after the last one: the old data is gone.
const cleared = () => {
  const answers = replaced();
  answers["workers secrets list --worker=lalia-registration"].shift();
  answers["durable-objects namespaces list --per-page 1000"].shift();
  answers["d1 list --per-page 1000"].shift();
  return answers;
};
const states = { "the old service": account, "the new service beside the old data": replaced };

function ask(answers, faults = {}) {
  const lines = [];
  const unplanned = [];
  const open = look(args => {
    const key = args.join(" ");
    if (!(key in answers)) unplanned.push(key);
    if (faults[key]) return faults[key];
    const answer = answers[key];
    const size = (answer.deployments ?? answer).length;
    const info = `result_info: ${JSON.stringify({ page: 1, count: size, total_count: size })}\n`;
    return { status: 0, stdout: JSON.stringify(answer), stderr: size === undefined || key.includes("secrets") ? "" : info };
  }, line => lines.push(line));
  const said = lines.join("\n");
  assert.deepEqual(unplanned, []);
  assert.doesNotMatch(said, /@|[0-9a-f]{32}|[0-9a-f]{8}-[0-9a-f]{4}|987654321098765432/);
  return { open, said };
}
const ours = `workers versions get ${id(1)} --worker=lalia-registration`;
const blog = `workers versions get ${id(2)} --worker=blog`;

test("a plain account has an answer to every question", () => {
  const { open, said } = ask(account());
  assert.equal(open, 0, said);
  assert.match(said, /number 41, uploaded 2026-12-18 09:59 UTC, live since 2026-12-18 10:00 UTC/);
  assert.match(said, /DISCORD_CLIENT_SECRET: there\n +RELAY_TOKEN_SHA256: there\n/);
  assert.match(said, /does not use: BETTER_AUTH_SECRET\n/);
  assert.match(said, /Its objects: Registration\n +Used by nothing else/);
  assert.match(said, /lead to it\?\n +auth\.example\.org\n/);
  assert.doesNotMatch(said, /unknown|MISSING|ALSO|STANDS OUT/);
  assert.match(said, /and nothing stands out\.$/);
});

test("the new service has an answer to every question, before and after the old data is deleted", () => {
  const before = ask(replaced());
  assert.equal(before.open, 0, before.said);
  assert.match(before.said, /MEMBER_KEY: there\n +ROSTER_SIGNING_KEY: there\n +NETWORK_ID: there\n/);
  assert.match(before.said, /does not use: BETTER_AUTH_SECRET\n/);
  assert.match(before.said, /Database of the old service: lalia-accounts\n +Its objects: Registration, Network\n +Used by nothing else/);
  assert.match(before.said, /and nothing stands out\.$/);
  const after = ask(cleared());
  assert.equal(after.open, 0, after.said);
  assert.match(after.said, /does not use: none\n/);
  assert.match(after.said, /Database of the old service: none\n +Its objects: Network\n +Used by nothing else/);
  assert.match(after.said, /and nothing stands out\.$/);
});

test("a key that the new service lost is named", () => {
  const answers = replaced();
  answers["workers secrets list --worker=lalia-registration"].pop();
  assert.match(ask(answers).said, /STANDS OUT:\n +ROSTER_SIGNING_KEY: there, but not as expected\n\n.*Do not go on yet\.$/);
});

test("a missing value is named", () => {
  const answers = account();
  answers["workers secrets list --worker=lalia-registration"].pop();
  answers[ours].bindings = answers[ours].bindings.filter(b => !["DISCORD_CLIENT_SECRET", "RELAY_TOKEN_SHA256"].includes(b.name));
  const { said } = ask(answers);
  assert.match(said, /DISCORD_CLIENT_SECRET: MISSING\n +RELAY_TOKEN_SHA256: not yet\..*\n +PUBLIC_ORIGIN: there/);
  assert.match(said, /STANDS OUT:\n +DISCORD_CLIENT_SECRET: MISSING\n\n.*Do not go on yet\.$/);
});

test("relays that do not ask yet are no reason to stop, and it says what to do", () => {
  const answers = account();
  answers[ours].bindings = answers[ours].bindings.filter(b => b.name !== "RELAY_TOKEN_SHA256");
  const { open, said } = ask(answers);
  assert.equal(open, 0);
  assert.match(said, /RELAY_TOKEN_SHA256: not yet\..*node keys\.mjs.*node deploy\.mjs/);
  assert.match(said, /and nothing stands out\.$/);
});

test("a value that is stored in another way is not simply there", () => {
  const answers = account();
  answers[ours].bindings.find(b => b.name === "RELAY_TOKEN_SHA256").type = "secret_text";
  answers["workers secrets list --worker=lalia-registration"].pop();
  const { said } = ask(answers);
  assert.match(said, /DISCORD_CLIENT_SECRET: there, but not as expected\n +RELAY_TOKEN_SHA256: there, but not as expected/);
});

const users = {
  "a worker with the database": a => a[blog].bindings.push({ name: "X", type: "d1", id: id(3) }),
  "a worker with the objects": a => a[blog].bindings.push({ name: "X", type: "durable_object_namespace", namespace_id: hex(3) }),
  "a worker that calls it": a => a[blog].bindings.push({ name: "X", type: "service", service: "lalia-registration" }),
  "a second live version of a worker": a => {
    a["workers deployments list --per-page 100 --worker=blog"] = deployed(id(2), id(5));
    a[`workers versions get ${id(5)} --worker=blog`] = version(5, [{ name: "X", type: "d1", database_id: id(3) }]);
  },
  "a Pages project": a => { a["pages list"][0].deployment_configs.preview = { d1_databases: { X: { id: id(3) } } }; },
  "a reference": a => a["workers get lalia-registration"].references.queues.push({ queue_id: hex(5), queue_name: "mail" }),
};
for (const [state, made] of Object.entries(states)) for (const [who, change] of Object.entries(users)) {
  test(`${who} is another user of ${state}`, () => {
    const answers = made();
    change(answers);
    const { open, said } = ask(answers);
    assert.equal(open, 0, said);
    assert.match(said, /STANDS OUT:\n +ALSO USED BY: (worker blog|Pages project site|queues: mail)\n\n.*Do not go on yet\.$/);
    assert.doesNotMatch(said, /Used by nothing else/);
  });
}

test("what the tool fails to say is unknown, for every command", () => {
  const bad = {
    "an error": { status: 1, stdout: "", stderr: `Not allowed for someone@example.org ${hex(7)}` },
    "no JSON": { status: 0, stdout: `someone@example.org ${hex(7)}`, stderr: "" },
    "another form": { status: 0, stdout: `{"error":"someone@example.org"}`, stderr: "" },
    "null": { status: 0, stdout: "null", stderr: "" },
    "an error after a whole answer": null,
    "nothing": { status: null, stdout: null, stderr: null },
  };
  for (const made of Object.values(states)) for (const key of Object.keys(made())) {
    for (const [what, reply] of Object.entries(bad)) {
      const { open, said } = ask(made(), { [key]: reply ?? { status: 1, stdout: JSON.stringify(made()[key]),
        stderr: `result_info: {"total_count":0}\n` } });
      assert.ok(open > 0, `${key}: ${what}\n${said}`);
      assert.match(said, /unknown: /);
      assert.match(said, /Do not go on/);
    }
  }
});

test("a database that the new service should not have is unknown", () => {
  const answers = replaced();
  answers[ours].bindings.push({ name: "AUTH_DB", type: "d1", database_id: id(3) });
  const { open, said } = ask(answers);
  assert.equal(open, 1, said);
  assert.match(said, /unknown: it uses a database, but this version has none/);
});

test("a list that goes on is unknown, as is one that does not say", () => {
  for (const key of Object.keys(account()).filter(k => /^(workers list|durable|d1|pages|workers (dep|sec))/.test(k))) {
    const stdout = JSON.stringify(account()[key]);
    for (const stderr of [...key.includes("secrets") ? [] : [""], `result_info: {"count":2,"total_count":300}\n`]) {
      const { open, said } = ask(account(), { [key]: { status: 0, stdout, stderr } });
      assert.ok(open > 0, key);
      if (!key.includes("secrets")) assert.doesNotMatch(said, /Used by nothing else/);
    }
  }
});

const surprises = {
  "another database": a => { a["d1 list --per-page 1000"][0].name = "other"; },
  "the old service without its database": a => { a[ours].bindings = a[ours].bindings.filter(b => b.type !== "d1"); },
  "two databases of the same name": a => { a["d1 list --per-page 1000"][1].name = "lalia-accounts"; },
  "two live versions": a => {
    a["workers deployments list --per-page 100 --worker=lalia-registration"] = deployed(id(1), id(6));
    a[`workers versions get ${id(6)} --worker=lalia-registration`] = version(6, []);
  },
  "a worker without a deployment": a => { a["workers deployments list --per-page 100 --worker=blog"] = { deployments: [] }; },
  "an e-mail address as a name": a => { a["workers get lalia-registration"].references.domains[0].hostname = "someone@example.org"; },
  "a version that is an option": a => { a["workers deployments list --per-page 100 --worker=blog"].deployments[1].versions[0].version_id = "--x"; },
  "a worker that is an option": a => { a["workers list --per-page 100"][1].name = "-x"; },
  "a deployment without a date": a => { delete a["workers deployments list --per-page 100 --worker=blog"].deployments[0].created_on; },
  "an ID as a name": a => { a["durable-objects namespaces list --per-page 1000"][0].class = hex(6); },
};
for (const [what, change] of Object.entries(surprises)) {
  test(`${what} leaves something unknown`, () => {
    const answers = account();
    change(answers);
    const { open, said } = ask(answers);
    assert.ok(open > 0, said);
  });
}
