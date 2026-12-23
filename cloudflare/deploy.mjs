// Deploy only the prebuilt output whose source download was exercised.
import { execFileSync } from "node:child_process";
import { createPrivateKey, createPublicKey } from "node:crypto";
import { existsSync, readFileSync, realpathSync } from "node:fs";
import { isAbsolute, relative, sep } from "node:path";
import { isDeepStrictEqual } from "node:util";
import { revision, sourceLink, stamp } from "./notices.mjs";

const args = process.argv.slice(2);
// Local acknowledgement only. Never forward this switch to cf.
const recovery = args[0] === "--with-recovery";
if (recovery) args.shift();
const check = args[0] === "--check";
if (check) args.shift();
if (!(check && args.length === 0) && !(args.length === 2 && args[0] === "--secrets-file" && isAbsolute(args[1]))) {
  throw new Error("Usage: node deploy.mjs [--with-recovery] [--check] [--secrets-file /absolute/path/to/secrets.json]");
}
if (args.length) {
  args[1] = realpathSync(args[1]);
  if (!relative("..", args[1]).startsWith(`..${sep}`) || !args[1].endsWith(".json")) {
    throw new Error("Use a private JSON file outside the checkout.");
  }
}

const source = revision();
const build = existsSync(stamp) ? JSON.parse(readFileSync(stamp)) : null;
if (!source || build?.source !== source || build.sourceURL !== sourceLink(source, build.verifier)) {
  throw new Error("Release requires a matching clean build with a source download.");
}
const config = JSON.parse(readFileSync(".cloudflare/output/v1/workers/default/worker.config.json"));
const object = { type: "durable-object", storage: "sqlite" };
const publicBindings = ["PUBLIC_ORIGIN", "RELAY_TOKEN_SHA256", "DISCORD_CLIENT_ID", "DISCORD_GUILD_ID",
  "DISCORD_ROLE_ID", "DISCORD_ADMISSION", "GOOGLE_CLIENT_ID", "RESET_FROM"];
const types = new Map(publicBindings.map(name => [name, "text"]));
types.set("SOURCE", "assets");
types.set("AUTH_DB", "d1");
types.set("AUTH_BURST", "rate-limit");
types.set("BETTER_AUTH_SECRET", "secret");
types.set("DISCORD_CLIENT_SECRET", "secret");
if (process.env.GOOGLE_CLIENT_ID) types.set("GOOGLE_CLIENT_SECRET", "secret");
if (process.env.RESET_FROM) types.set("EMAIL", "send-email");
if (recovery) {
  const pin = process.env.RECOVERY_SERVICE;
  if (!/^[0-9a-f]{64}$/.test(pin ?? "") ||
      !isDeepStrictEqual(config.exports?.Recovery, object) ||
      !isDeepStrictEqual(config.env.RECOVERY_SERVICE, { type: "text", value: pin }) ||
      !isDeepStrictEqual(config.env.RECOVERY_SIGNING_KEY, { type: "secret" })) {
    throw new Error("Recovery requires a matching public pin, signing secret binding and SQLite object.");
  }
  types.set("RECOVERY_SERVICE", "text");
  types.set("RECOVERY_SIGNING_KEY", "secret");
  if (args.length) {
    // Match the canonical Ed25519 seed encoding used by the Worker. Never
    // propagate JSON parser excerpts, key bytes or OpenSSL diagnostics.
    let matches = false;
    try {
      const value = JSON.parse(readFileSync(args[1])).RECOVERY_SIGNING_KEY;
      if (typeof value === "string" && /^302e020100300506032b657004220420[0-9a-f]{64}$/.test(value)) {
        const key = createPrivateKey({ key: Buffer.from(value, "hex"), format: "der", type: "pkcs8" });
        const { x } = createPublicKey(key).export({ format: "jwk" });
        matches = Buffer.from(x, "base64url").toString("hex") === pin;
      }
    } catch {
      // Fail closed below without including any input.
    }
    if (!matches) throw new Error("Recovery signing key unavailable or does not match the public pin.");
  }
} else if (Object.hasOwn(config.exports ?? {}, "Recovery") || "RECOVERY_SERVICE" in config.env ||
           "RECOVERY_SIGNING_KEY" in config.env || process.env.RECOVERY_SERVICE) {
  throw new Error("Recovery deployment requires explicit --with-recovery.");
}
for (const key of publicBindings) {
  if (config.env[key]?.value !== (process.env[key] || undefined)) {
    throw new Error(`Build does not match the deployment setting ${key}.`);
  }
}
const origin = URL.parse(process.env.PUBLIC_ORIGIN);
if (origin?.protocol !== "https:" || origin.port || origin.origin !== process.env.PUBLIC_ORIGIN) {
  throw new Error("Set PUBLIC_ORIGIN to the canonical HTTPS origin without a port or trailing slash.");
}
// Only the string form of a custom domain is allowed; objects can enable previews.
if (!Array.isArray(config.domains) || config.domains.length !== 1 || config.domains[0] !== origin.hostname) {
  throw new Error("Build must have exactly the PUBLIC_ORIGIN hostname as its sole custom domain.");
}
if (config.workersDev !== false || config.previewUrls !== false) {
  throw new Error("Build must explicitly disable workersDev and previewUrls.");
}
if ("route" in config || "routes" in config || "triggers" in config) {
  throw new Error("Build must not declare additional routes or triggers.");
}
if (!isDeepStrictEqual(config.env.AUTH_BURST, {
  type: "rate-limit", namespace: "1763452881", simple: { limit: 80, period: 10 },
})) {
  throw new Error("Build must bind AUTH_BURST to the registration rate limit.");
}
if (!isDeepStrictEqual(config.exports, { Registration: object, ...recovery && { Recovery: object } }) ||
    Object.entries(config.env).some(([name, binding]) => !types.has(name) || types.get(name) !== binding?.type) ||
    [...types].some(([name, type]) => type !== "text" && !Object.hasOwn(config.env, name))) {
  throw new Error("Unexpected Worker exports or bindings.");
}
const options = { stdio: "inherit" };
if (recovery && !build.verifier) throw new Error("Recovery export requires verifier provenance.");
execFileSync(process.execPath, ["check-runtime.mjs", "--release"], options);
if (recovery) execFileSync("npm", ["run", "test:rebuild"], options);
execFileSync(process.execPath, ["notices.mjs", "--check"], options);
if (!check) {
  execFileSync("node_modules/.bin/cf", ["deploy", "--prebuilt", ...args], options);
}
