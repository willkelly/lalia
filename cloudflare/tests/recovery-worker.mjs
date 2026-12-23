// Local workerd fixture only. Authenticate against the synthetic D1 records
// from recovery-runtime.mjs, and move the service clock by a week for finalize.
import wasm from "./recovery.wasm";
import { recoveryVerifier } from "../recovery-wasm.mjs";
import { RecoveryAuthority } from "../recovery-authority.mjs";
import { recoveryDevice } from "../recovery-device.mjs";
import { accountRecovery, deviceRecovery } from "../recovery-router.mjs";
import { RecoveryObject } from "../recovery-object.mjs";
import { challengeRecovery, enrollRecovery } from "../recovery-enrollment.mjs";

const certify = recoveryVerifier(wasm);
const start = 1800000000000;

export class TestRouted extends RecoveryObject {
  constructor(ctx, env) {
    super(ctx, env, certify);
  }
}

export class TestRecovery {
  constructor(ctx, env) {
    this.env = env;
    this.storage = ctx.storage;
    const { AUTH_DB: db, service, key } = env;
    this.ready = crypto.subtle.importKey("pkcs8", Uint8Array.fromHex(key), "Ed25519", false, ["sign"])
      .then(privateKey => ({
        privateKey, authority: new RecoveryAuthority({ storage: ctx.storage, db, service, privateKey, certify }),
      }));
  }

  async fetch(request) {
    const { AUTH_DB: db, service, user } = this.env;
    const { authority, privateKey } = await this.ready;
    if (new URL(request.url).pathname === "/recovery/device") {
      const kind = (await request.clone().json()).kind;
      if (kind === "cancel_code") {
        this.cancellations = (this.cancellations ?? 0) + 1;
      }
      const response = await recoveryDevice(request, () => authority, () => start);
      if (kind === "advance" && this.dropAdvance && await response.clone().json() === true) {
        this.dropAdvance = false;
        return new Response(null, { status: 503 });
      }
      if (kind === "owner_heads" && this.observed && await response.clone().json()) this.observed();
      return response;
    }
    const { operation, proof } = await request.json();
    const sessionId = operation.kind === "challenge" ? "enroll"
      : operation.kind === "begin" && operation.request.attempt === 2 ? "begin2" : operation.kind;
    const login = { user, session: { id: sessionId, userId: user.id } };
    switch (operation.kind) {
      case "lose_next_advance_reply":
        this.dropAdvance = true;
        return Response.json(true);
      case "confirm_view":
        return Response.json(await authority.advanceStep(operation, proof, {
          login: { user, session: { id: "advance", userId: user.id } }, membership: operation.network,
        }));
      case "cancellation_posts":
        return Response.json(this.cancellations ?? 0);
      case "advance": {
        const result = await authority.advanceStep(operation, proof, { authorization: operation.authorization, now: start });
        // Diagnostics only for the local load fixture.
        const { sql } = this.storage;
        const [view] = sql.exec("SELECT tip FROM recovery_views").toArray();
        const [work] = sql.exec("SELECT sum(length(data))/32 AS count FROM recovery_check_chunks WHERE slot = 'upload'").toArray();
        return Response.json({ result, tip: view?.tip ?? null, working: work?.count ?? 0 });
      }
      case "challenge":
        return Response.json(await challengeRecovery(db, service, privateKey, login));
      case "enroll":
        return Response.json(await enrollRecovery(db, service, privateKey, login, operation.body));
      case "catch_up":
        return Response.json(await authority.catchUp(operation, login));
      case "sign_in":
      case "sign_in2":
        return Response.json(await authority.signInDevice(operation.request, login));
      case "devices":
        return Response.json(await authority.devices(operation, login));
      case "revoke_device":
        return Response.json(await authority.revokeDevice(operation.request, login));
      case "both_heads":
        return new Response(new ReadableStream({ start: controller => {
          this.observed = () => {
            const [{ n }] = this.storage.sql.exec("SELECT count(DISTINCT conversation) AS n FROM recovery_heads").toArray();
            if (n === 2) {
              this.observed = null;
              controller.enqueue(new TextEncoder().encode("true"));
              controller.close();
            }
          };
          this.observed();
        } }));
      case "status":
        return Response.json(await authority.status(operation, login));
      case "status_challenge":
        return Response.json(await authority.statusChallenge(start));
      case "advance_challenge":
        return Response.json(await authority.advanceChallenge(start));
      case "signed_status":
        return Response.json(await authority.signedStatus(operation.read, start));
      case "watch": {
        const stream = await authority.watchStatus(operation.read, start);
        return stream ? new Response(stream, { headers: {
          "content-type": "application/x-ndjson", "cache-control": "no-store",
        } }) : new Response(null, { status: 403 });
      }
      default: {
        const now = operation.kind === "finalize" ? start + 7 * 86400000 : start;
        return Response.json(await authority.apply(operation, proof, { login, now }));
      }
    }
  }
}

export default {
  fetch(request, env) {
    const { pathname, origin } = new URL(request.url);
    const ctx = { exports: { Recovery: env.Routed } };
    if (pathname === "/account/recovery") {
      const session = { id: request.headers.get("Test-Session"), userId: env.user.id };
      return accountRecovery(request, env, ctx, { user: env.user, session });
    }
    if (pathname === "/recovery/device" && origin === env.PUBLIC_ORIGIN) {
      return deviceRecovery(request, env, ctx);
    }
    return env.Recovery.getByName("test").fetch(request);
  },
};
