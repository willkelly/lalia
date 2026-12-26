import { hash, randomBytes } from "node:crypto";
import { readFileSync } from "node:fs";
import { Miniflare, convertV4MiniflareOptions } from "miniflare";

export const origin = "https://auth.example.org";
export const relayToken = "ab".repeat(32);
const signer = "3b6a27bcceb6a42d62a3a8d02a6f0d73653215771de243a63ac048a18b59da29"; // of the seed 0
export const settings = {
  PUBLIC_ORIGIN: origin, DISCORD_CLIENT_ID: "123456789", DISCORD_CLIENT_SECRET: "synthetic",
  DISCORD_GUILD_ID: "111", DISCORD_ROLE_ID: "222", FOUNDER_DISCORD_ID: "1000",
  RELAY_TOKEN_SHA256: hash("sha256", relayToken), NETWORK_ID: "07".repeat(32), SIGNER: signer,
  ROSTER_SIGNING_KEY: "302e020100300506032b657004220420" + "00".repeat(32), MEMBER_KEY: "0b".repeat(32),
};

// The service as it is deployed, on the same runtime. `discord` answers for
// Discord, and nothing else can be reached. Whatever the service writes to its
// log must be the one fixed line.
export function service(folder, discord, { bindings = {}, limit = 1e6 } = {}) {
  const code = ["first", "worker", "bytes", "discord", "limit", "network", "notices", "rules"].map(name => ({ type: "ESModule", path: `${name}.mjs` }));
  return new Miniflare(convertV4MiniflareOptions({
    compatibilityDate: "2026-09-01", modulesRoot: ".",
    modules: [...code, { type: "CompiledWasm", path: "rules.wasm" }],
    bindings: { ...settings, ...bindings }, resourcePersistencePath: folder,
    durableObjects: Object.fromEntries(["Network", "Registration", "Recovery"]
      .map(className => [className, { className, useSQLite: true }])),
    ratelimits: { AUTH_BURST: { namespace_id: "1763452881", simple: { limit, period: 10 } } },
    outboundService: discord, handleStructuredLogs: ({ message }) => logged.push(message),
  }));
}

export const logged = [];

const wasm = new WebAssembly.Instance(new WebAssembly.Module(readFileSync("tests/devices.wasm"))).exports;
function call(op, device, ...parts) {
  const input = Buffer.concat([Buffer.of(device), Buffer.from(settings.NETWORK_ID, "hex"), ...parts]);
  const at = wasm.input(input.length);
  new Uint8Array(wasm.memory.buffer, at, input.length).set(input);
  const length = wasm.call(op);
  return Buffer.from(new Uint8Array(wasm.memory.buffer, wasm.output(), length));
}
const unhex = text => Buffer.from(text, "hex");
const number = n => { const bytes = Buffer.alloc(8); bytes.writeBigUInt64LE(BigInt(n)); return bytes; };

// What the devices of the app send, made by the app's own Rust.
export const devices = {
  join: (device, member, name) => call(0, device, unhex(member), Buffer.from(name)).toString("base64"),
  read: (device, roster) => call(1, device, Buffer.from(roster ?? "", "base64")).toString("base64"),
  remove: (device, base, member) => call(2, device, number(base), Buffer.of(0), unhex(member)).toString("base64"),
  letIn: (device, base, member) => call(2, device, number(base), Buffer.of(1), unhex(member)).toString("base64"),
  makeAdmin: (device, base, member) => call(2, device, number(base), Buffer.of(2), unhex(member)).toString("base64"),
  removeAdmin: (device, base, member) => call(2, device, number(base), Buffer.of(3), unhex(member)).toString("base64"),
  channel: (device, base, n) => call(5, device, number(base), Buffer.of(n)).toString("base64"),
  yes: (device, base, member, other) => call(7, device, number(base), unhex(member), Buffer.of(other)).toString("base64"),
  bridgeLine: device => call(10, device).toString(),
  mirror: (device, base, discord, from, to) => call(11, device, number(base), number(discord), Buffer.of(from === null ? 0 : 1),
    Buffer.from(`${from ?? ""}\n${to}`)).toString("base64"),
  code: device => call(8, device).toString(),
  id: device => call(3, device).toString("hex"),
};

// A roster as a device reads it, or null if it would refuse it.
export function describe(roster) {
  const text = call(4, 0, unhex(settings.SIGNER), Buffer.from(roster, "base64")).toString();
  if (!text) return null;
  const lines = text.split("\n").map(line => line.split(" "));
  const of = kind => lines.filter(([k]) => k === kind).map(([, ...rest]) => rest);
  return {
    version: Number(of("version")[0][0]),
    members: new Map(of("member").map(([id, active, role, ...name]) => [id, { active: active === "true", role, name: name.join(" ") }])),
    devices: new Map(of("device").map(([id, active, owner]) => [id, { active: active === "true", owner }])),
    bridges: of("bridge").map(([id, active]) => ({ id, active: active === "true" })),
    mirrored: of("mirrored").map(name => name.join(" ")),
    readers: of("reader").map(([id]) => id),
  };
}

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
