import { hash, randomBytes } from "node:crypto";
import { Miniflare, convertV4MiniflareOptions } from "miniflare";
import { network, signer, signingKey } from "./devices.mjs";
export { describe, devices } from "./devices.mjs";

export const origin = "https://auth.example.org";
export const relayToken = "ab".repeat(32);
export const settings = {
  PUBLIC_ORIGIN: origin, DISCORD_CLIENT_ID: "123456789", DISCORD_CLIENT_SECRET: "synthetic",
  DISCORD_GUILD_ID: "111", DISCORD_ROLE_ID: "222", FOUNDER_DISCORD_ID: "1000",
  RELAY_TOKEN_SHA256: hash("sha256", relayToken), NETWORK_ID: network, SIGNER: signer,
  ROSTER_SIGNING_KEY: signingKey, MEMBER_KEY: "0b".repeat(32),
};

// The service as it is deployed, on the same runtime. `discord` answers for
// Discord, and nothing else can be reached. Whatever the service writes to its
// log must be the one fixed line.
export function service(folder, discord, { bindings = {}, limit = 1e6 } = {}) {
  const code = ["first", "worker", "bytes", "discord", "downloads", "limit", "network", "notices", "rules"].map(name => ({ type: "ESModule", path: `${name}.mjs` }));
  return new Miniflare(convertV4MiniflareOptions({
    compatibilityDate: "2026-09-01", modulesRoot: ".",
    modules: [...code, { type: "CompiledWasm", path: "rules.wasm" }],
    bindings: { ...settings, ...bindings }, resourcePersistencePath: folder,
    durableObjects: Object.fromEntries(["Network", "Registration", "Recovery"]
      .map(className => [className, { className, useSQLite: true }])),
    r2Buckets: ["RELEASES"],
    ratelimits: { AUTH_BURST: { namespace_id: "1763452881", simple: { limit, period: 10 } } },
    outboundService: discord, handleStructuredLogs: ({ message }) => logged.push(message),
  }));
}

export const logged = [];

// The part of the app that signs in.
export function app(mf) {
  const word = () => randomBytes(32).toString("base64url");
  const post = async (path, body, headers) => {
    const reply = await mf.dispatchFetch(origin + path, { method: "POST", redirect: "manual",
      headers: { "Content-Type": "application/json", ...headers }, body: JSON.stringify(body) });
    return { status: reply.status, body: await reply.json() };
  };
  return {
    post,
    start() {
      const [state, secret] = [word(), word()];
      const challenge = hash("sha256", secret, "base64url");
      return { state, secret, link: `/join?${new URLSearchParams({ port: 41234, state, challenge })}` };
    },
    get: (path, cookie) => mf.dispatchFetch(origin + path, { redirect: "manual", headers: cookie ? { Cookie: cookie } : {} }),
    relay: (device, token = relayToken) => mf.dispatchFetch(`${origin}/relay-auth`, { method: "POST",
      headers: { Authorization: `Bearer ${token}`, "X-Iroh-Endpoint-Id": device, "X-Iroh-NodeId": device } }),
  };
}

// Whoever signs in with `discord`, up to the member that the service sees.
export async function signIn(own) {
  const { link, secret } = own.start();
  const begun = await own.get(link);
  const state = new URL(begun.headers.get("Location")).searchParams.get("state");
  const cookie = begun.headers.get("Set-Cookie").split(";")[0];
  const done = await own.get(`/api/auth/callback/discord?${new URLSearchParams({ code: "code-of-discord", state })}`, cookie);
  const code = new URL(done.headers.get("Location")).searchParams.get("code");
  return { code, secret, member: (await own.post("/network/ask", { code, secret })).body.member };
}
