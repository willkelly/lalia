import { bindings, defineConfig, exports } from "cf/config";
import * as firstEntrypoint from "./first.mjs" with { type: "cf-worker" };
import * as entrypoint from "./worker.mjs" with { type: "cf-worker" };

const forms = {
  PUBLIC_ORIGIN: /^https:\/\/[a-z0-9.-]+$/,
  DISCORD_CLIENT_ID: /^[1-9]\d{0,19}$/,
  DISCORD_GUILD_ID: /^[1-9]\d{0,19}$/,
  DISCORD_ROLE_ID: /^[1-9]\d{0,19}$/,
  FOUNDER_DISCORD_ID: /^[1-9]\d{0,19}$/,
  RELAY_TOKEN_SHA256: /^[0-9a-f]{64}$/,
  NETWORK_ID: /^[0-9a-f]{64}$/,
  SIGNER: /^[0-9a-f]{64}$/,
};
const value = (key: keyof typeof forms) => {
  const text = process.env[key];
  if (!text || !forms[key].test(text)) throw new Error(`${key} is missing or has a wrong form.`);
  return text;
};
const texts = Object.keys(forms).map(key => [key, bindings.text(value(key as keyof typeof forms))]);
const commit = process.env.SOURCE_COMMIT;
if (commit && !/^[0-9a-f]{40}$/.test(commit)) throw new Error("SOURCE_COMMIT has a wrong form.");
const object = exports.durableObject({ storage: "sqlite" });
// Those that are live of the service before this one: kept, or deleted with
// everything in them.
const old = (process.env.OLD_CLASSES ?? "").split(",").filter(Boolean);
if (old.some(name => name !== "Registration" && name !== "Recovery")) throw new Error("OLD_CLASSES has an unknown class.");
const deleting = process.env.DELETE_OLD_CLASSES === "yes";

export default defineConfig({
  worker: {
    name: "lalia-registration",
    domains: [new URL(value("PUBLIC_ORIGIN")).hostname],
    workersDev: false,
    previewUrls: false,
    entrypoint: old.length && !deleting ? firstEntrypoint : entrypoint,
    compatibilityDate: "2026-09-01",
    exports: {
      Network: object,
      ...Object.fromEntries(old.map(name => [name, deleting ? exports.durableObject({ state: "deleted" }) : object])),
    },
    env: {
      ...Object.fromEntries(texts),
      SOURCE_COMMIT: commit && bindings.text(commit),
      AUTH_BURST: bindings.rateLimit({ namespace: "1763452881", simple: { limit: 80, period: 10 } }),
      RELEASES: bindings.r2({ name: "lalia-releases" }),
      DISCORD_CLIENT_SECRET: bindings.secret(),
      MEMBER_KEY: bindings.secret(),
      ROSTER_SIGNING_KEY: bindings.secret(),
    },
    limits: { cpuMs: 500 },
    // A query holds codes, so no request is logged, only what worker.mjs says.
    observability: {
      redactQueryString: true,
      logs: { enabled: true, invocationLogs: false },
      traces: { enabled: false },
    },
  },
});
