import assert from "node:assert/strict";
import { hash, randomBytes } from "node:crypto";
import { existsSync, globSync, readFileSync } from "node:fs";
import { Miniflare, Response, convertV4MiniflareOptions } from "miniflare";
import { migrations, recoveryMigrations } from "./migrations.mjs";

export const origin = "https://auth.example.org";
export const discord = "123456789012345678";
export const relayToken = randomBytes(32).toString("hex");
const worker = ".cloudflare/output/v1/workers/default";
const root = `${worker}/bundle`;
const directory = `${worker}/assets`;
const sender = "account@example.org";
function authBurst() {
  const binding = JSON.parse(readFileSync(`${worker}/worker.config.json`)).env.AUTH_BURST;
  assert.deepEqual(binding, {
    type: "rate-limit", namespace: "1763452881", simple: { limit: 80, period: 10 },
  });
  return binding;
}

// Miniflare's native limiter uses the storage worker's wall clock. For the
// boundary test only, pass the built Worker one never-expiring window. The
// Worker still chooses every key and handles every request and response.
const fixedWindow = limit => ({
  type: "ESModule", path: `${root}/fixed-window.js`,
  contents: `
    import worker from "./index.js";
    export * from "./index.js";
    const counts = new Map();
    const AUTH_BURST = {
      async limit({ key }) {
        const used = (counts.get(key) ?? 0) + 1;
        counts.set(key, used);
        return { success: used <= ${limit} };
      },
    };
    export default {
      fetch(request, env, ctx) {
        return worker.fetch(request, { ...env, AUTH_BURST }, ctx);
      },
    };
  `,
});

const options = (secret, recovery, identity, modules, burst) => convertV4MiniflareOptions({
  compatibilityDate: "2026-09-01", cf: false,
  modulesRoot: root, modules,
  ...existsSync(directory) && { assets: {
    directory, binding: "SOURCE", run_worker_first: true, routerConfig: { has_user_worker: true },
  } },
  bindings: {
    PUBLIC_ORIGIN: origin, BETTER_AUTH_SECRET: secret,
    RELAY_TOKEN_SHA256: hash("sha256", relayToken),
    DISCORD_CLIENT_ID: "123456789", DISCORD_CLIENT_SECRET: "mock",
    DISCORD_GUILD_ID: "111", DISCORD_ROLE_ID: "222",
    RESET_FROM: sender,
    ...recovery,
  },
  email: { send_email: [{ name: "EMAIL", allowed_sender_addresses: [sender] }] },
  unsafeLocalExplorer: true,
  d1Databases: ["AUTH_DB"],
  ratelimits: { AUTH_BURST: burst },
  durableObjects: {
    Registration: { className: "Registration", useSQLite: true },
    ...recovery && { Recovery: { className: "Recovery", useSQLite: true } },
  },
  outboundService(request) {
    const { id, username } = identity();
    switch (request.url) {
      case "https://discord.com/api/oauth2/token":
        return Response.json({ token_type: "Bearer", scope: "identify email guilds.members.read", access_token: "mock" });
      case "https://discord.com/api/v10/users/@me":
        return Response.json({ id, username, verified: true, email: `${username}@example.org` });
      case "https://discord.com/api/v10/users/@me/guilds/111/member":
        return Response.json({ user: { id }, roles: ["222"], pending: false });
      default: throw new Error("Unexpected outbound request");
    }
  },
});

export function runtime(recovery, identity = () => ({ id: discord, username: "river" })) {
  const secret = crypto.randomUUID();
  const modules = ["index.js", ...globSync("assets/*.{js,wasm}", { cwd: root })]
    .map(path => ({ type: path.endsWith(".wasm") ? "CompiledWasm" : "ESModule", path: `${root}/${path}` }));
  const { namespace, simple } = authBurst();
  const config = (namespace_id = namespace, entry = modules) =>
    options(secret, recovery, identity, entry, { namespace_id, simple });
  const mf = new Miniflare(config());
  // Model a second location with independent burst counters. D1, the
  // registry and its keyed quotas survive the Miniflare reconfiguration.
  return {
    mf,
    secondLocation: () => mf.setOptions(config("2")),
    fixedBurstWindow: () => mf.setOptions(config(namespace, [fixedWindow(simple.limit), ...modules])),
  };
}

export async function migrate(mf, { recovery = false } = {}) {
  const db = await mf.getD1Database("AUTH_DB");
  for (const source of recovery ? recoveryMigrations : migrations) {
    const migration = source.replace(/^--.*$/gm, "");
    // Top-level statements start at column one. Keep trigger bodies through END.
    await db.batch(migration.split(/;(?=\s*^(?!END;)\S)/m).map(s => db.prepare(s)));
  }
  return db;
}
