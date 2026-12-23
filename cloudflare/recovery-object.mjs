import { json } from "./http.mjs";
import { RecoveryAuthority } from "./recovery-authority.mjs";
import { recoveryDevice } from "./recovery-device.mjs";
import { recoveryKey } from "./recovery-router.mjs";
import { MoreRecoveryChecks } from "./recovery-wasm.mjs";

// The service entry supplies its own verifier. This object has no public
// URL: only the Worker can construct an internal request with a login.
export class RecoveryObject {
  constructor(ctx, env, certify) {
    this.admission = {
      DISCORD_ADMISSION: env.DISCORD_ADMISSION,
      DISCORD_GUILD_ID: env.DISCORD_GUILD_ID, DISCORD_ROLE_ID: env.DISCORD_ROLE_ID,
    };
    this.ready = recoveryKey(env).then(privateKey => new RecoveryAuthority({
      storage: ctx.storage, db: env.AUTH_DB, service: env.RECOVERY_SERVICE, privateKey, certify,
    }));
  }

  async fetch(request) {
    const authority = await this.ready;
    const { pathname } = new URL(request.url);
    if (pathname === "/recovery/device") return recoveryDevice(request, () => authority);
    if (request.method === "POST" && (pathname === "/internal/relay" || pathname === "/internal/relay-removal")) {
      const route = await request.json();
      const allowed = pathname === "/internal/relay" ? authority.relayAllowed(route) : !authority.relayRemoved(route);
      return json(allowed ? 200 : 403, allowed);
    }
    if (pathname !== "/internal/recovery" || request.method !== "POST") return json(404, { error: "not_found" });
    const { body, login } = await request.json();
    const { kind, network, account, membership, operation, proof } = body;
    const scope = { network, account };
    let result;
    try {
      switch (kind) {
        case "native_invite":
          result = await authority.registerInvitation(body.request, login, this.admission);
          break;
        case "native_return":
          result = authority.readmittedAccount(scope, body.candidates);
          break;
        case "native_offer":
          if (body.signup && body.digest === undefined) {
            result = await authority.registration(scope, login, this.admission, body.serviceAccount);
            break;
          }
          result = await authority.discordAdmission(body.request, login, this.admission, true, body.digest);
          break;
        case "native_admit":
          result = await authority.discordAdmission(body.request, login, this.admission, false, body.digest);
          break;
        case "native_directory": {
          const proof = await authority.catchUp(scope, login, body.serviceAccount);
          if (proof) result = { network_pin: proof.pin, account, confirmed_directory: proof.directory };
          break;
        }
        case "sign_in":
          result = await authority.signInDevice(body.request, login, body.serviceAccount);
          break;
        case "devices":
          result = await authority.devices(scope, login);
          break;
        case "placement":
          result = await authority.setPlacement(body.request, login);
          break;
        case "revoke_device":
          result = await authority.revokeDevice(body.request, login);
          break;
        case "advance":
          result = await authority.advanceStep(scope, proof, { login, membership });
          break;
        case "catch_up":
          result = await authority.catchUp(scope, login);
          break;
        case "status":
          result = await authority.status({ ...scope, authority: body.authority }, login);
          break;
        case "apply": {
          const receipt = await authority.apply(operation, proof, { login, now: Date.now() });
          if (receipt) result = { row: receipt.row, signature: receipt.signature };
          break;
        }
      }
    } catch (error) {
      if (error instanceof MoreRecoveryChecks) return json(409, { error: "advance_required" });
      throw error;
    }
    return result ? json(200, result) : json(403, { error: "unavailable" });
  }
}
