// Exercise the actual Worker Wasm ABI, SQLite Durable Object and D1 together.
// The only identities and service key in this test are generated locally.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { Miniflare, convertV4MiniflareOptions } from "miniflare";
import { migrate, origin } from "./runtime.mjs";

export async function recoveryRuntime(t, path, { loadFixture = false, tls } = {}) {
  const { privateKey, publicKey } = await crypto.subtle.generateKey("Ed25519", true, ["sign", "verify"]);
  // The load fixture's enrollment was signed by fixture::key(86).
  const key = loadFixture ? "302e020100300506032b657004220420" + "56".repeat(32)
    : new Uint8Array(await crypto.subtle.exportKey("pkcs8", privateKey)).toHex();
  const service = loadFixture
    ? Buffer.from((await crypto.subtle.exportKey("jwk", await crypto.subtle.importKey(
      "pkcs8", Uint8Array.fromHex(key), "Ed25519", true, ["sign"]))).x, "base64url").toString("hex")
    : new Uint8Array(await crypto.subtle.exportKey("raw", publicKey)).toHex();
  const user = { id: "owner", discordId: "123456789012345678" };
  const root = join(import.meta.dirname, "..");
  const modules = [
    "tests/recovery-worker", "recovery-wasm", "recovery-authority", "recovery-coordinator",
    "recovery-router", "recovery-object",
    "recovery-enrollment", "recovery-store", "recovery-policy", "recovery-proof", "proof", "http", "recovery-device",
  ].map(name => ({ type: "ESModule", path: join(root, `${name}.mjs`) }));
  modules.push({ type: "CompiledWasm", path: join(root, "tests/recovery.wasm"), contents: readFileSync(path) });
  const mf = new Miniflare(convertV4MiniflareOptions({
    compatibilityDate: "2026-09-01", cf: false, modulesRoot: root, modules,
    ...tls,
    bindings: { service, key, user, RECOVERY_SERVICE: service, RECOVERY_SIGNING_KEY: key, PUBLIC_ORIGIN: origin },
    d1Databases: ["AUTH_DB"],
    durableObjects: {
      Recovery: { className: "TestRecovery", useSQLite: true },
      Routed: { className: "TestRouted", useSQLite: true },
    },
    outboundService: () => { throw new Error("Unexpected outbound request"); },
  }));
  t.after(() => mf.dispose());
  const db = await migrate(mf, { recovery: true });
  await db.batch([
    db.prepare(`INSERT INTO user(id,name,email,emailVerified,recoveryBlocked,discordId,createdAt,updatedAt)
      VALUES (?, 'Owner','owner@example.org',0,1,?,CURRENT_TIMESTAMP,CURRENT_TIMESTAMP)`).bind(user.id, user.discordId),
    db.prepare(`INSERT INTO account(id,accountId,providerId,userId,createdAt,updatedAt)
      VALUES ('discord',?,'discord',?,CURRENT_TIMESTAMP,CURRENT_TIMESTAMP)`).bind(user.discordId, user.id),
    ...["enroll", "renew", "begin", "begin2", "finalize", "catch_up", "status", "cancel", "advance", "sign_in",
      "sign_in2", "devices", "revoke_device"].map(id => db.prepare(`INSERT INTO session
      (id,userId,token,discordSignIn,createdAt,updatedAt,expiresAt)
      VALUES (?,?,?,1,CURRENT_TIMESTAMP,CURRENT_TIMESTAMP,datetime('now','+1 day'))`)
      .bind(id, user.id, crypto.randomUUID())),
  ]);
  async function call(operation, proof) {
    const response = await mf.dispatchFetch(origin, {
      method: "POST", body: JSON.stringify({ operation, proof }),
    });
    assert.equal(response.status, 200, operation.kind);
    return response.json();
  }
  const watch = read => mf.dispatchFetch(origin, {
    method: "POST", body: JSON.stringify({ operation: { kind: "watch", read } }),
  });
  async function routed(body, session, expected = 200) {
    const path = session ? "/account/recovery" : "/recovery/device";
    const response = await mf.dispatchFetch(origin + path, {
      method: "POST", headers: {
        "Content-Type": "application/json", ...session && { Origin: origin, "Test-Session": session },
      },
      body: JSON.stringify(body),
    });
    assert.equal(response.status, expected, body.kind);
    assert.equal(response.headers.get("cache-control"), "no-store");
    return response.json();
  }
  return { service, call, watch, routed, db, user, privateKey, origin: tls ? (await mf.ready).origin : undefined };
}
