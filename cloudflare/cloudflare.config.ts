import { bindings, defineConfig, exports } from "cf/config";
import * as entrypoint from "./entry.mjs" with { type: "cf-worker" };
import * as recoveryEntrypoint from "./recovery-entry.mjs" with { type: "cf-worker" };

const origin = process.env.PUBLIC_ORIGIN;
function discordId(key: string) {
  const id = process.env[key];
  if (!id || !/^[1-9][0-9]{0,19}$/.test(id)) throw new Error(`Set ${key} to a Discord ID.`);
  return bindings.text(id);
}
const google = process.env.GOOGLE_CLIENT_ID;
const sender = process.env.RESET_FROM;
const relay = process.env.RELAY_TOKEN_SHA256;
if (relay && !/^[0-9a-f]{64}$/.test(relay)) throw new Error("Invalid RELAY_TOKEN_SHA256.");
const recovery = process.env.RECOVERY_SERVICE;
const admission = process.env.DISCORD_ADMISSION;
if (admission && (!recovery || !/^[0-9a-f]{64}:[0-9a-f]{64}:(?:[0-9a-f]{2}){1,4096}$/.test(admission))) {
  throw new Error("Discord admission requires recovery and a genesis:founder:delegation binding.");
}
if (recovery && (!/^[0-9a-f]{64}$/.test(recovery) || !process.env.LALIA_RECOVERY_WASM)) {
  throw new Error("Set RECOVERY_SERVICE to the public key and LALIA_RECOVERY_WASM to the verifier.");
}
if (!origin || !origin.startsWith("https://") || new URL(origin).origin !== origin || new URL(origin).port) {
  throw new Error("Set PUBLIC_ORIGIN to the canonical HTTPS origin without a port or trailing slash.");
}

export default defineConfig({
  worker: {
    name: "lalia-registration",
    domains: [new URL(origin).hostname],
    workersDev: false,
    previewUrls: false,
    entrypoint: recovery ? recoveryEntrypoint : entrypoint,
    assets: { runWorkerFirst: true },
    compatibilityDate: "2026-09-01",
    exports: {
      Registration: exports.durableObject({ storage: "sqlite" }),
      ...recovery && { Recovery: exports.durableObject({ storage: "sqlite" }) },
    },
    env: {
      SOURCE: bindings.assets(),
      PUBLIC_ORIGIN: bindings.text(origin),
      RELAY_TOKEN_SHA256: relay && bindings.text(relay),
      AUTH_DB: bindings.d1({ name: "lalia-accounts" }),
      AUTH_BURST: bindings.rateLimit({ namespace: "1763452881", simple: { limit: 80, period: 10 } }),
      BETTER_AUTH_SECRET: bindings.secret(),
      DISCORD_CLIENT_ID: discordId("DISCORD_CLIENT_ID"),
      DISCORD_GUILD_ID: discordId("DISCORD_GUILD_ID"),
      DISCORD_ROLE_ID: discordId("DISCORD_ROLE_ID"),
      DISCORD_ADMISSION: admission && bindings.text(admission),
      DISCORD_CLIENT_SECRET: bindings.secret(),
      RECOVERY_SERVICE: recovery && bindings.text(recovery),
      RECOVERY_SIGNING_KEY: recovery && bindings.secret(),
      GOOGLE_CLIENT_ID: google && bindings.text(google),
      GOOGLE_CLIENT_SECRET: google && bindings.secret(),
      RESET_FROM: sender && bindings.text(sender),
      EMAIL: sender && bindings.sendEmail({ allowedSenderAddresses: [sender] }),
    },
    limits: { cpuMs: 500 },
    observability: {
      redactQueryString: true,
      logs: { enabled: true, invocationLogs: false },
      traces: { enabled: false },
    },
  },
});
