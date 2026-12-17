import wasm from "lalia-recovery.wasm";
import { RecoveryObject } from "./recovery-object.mjs";
import { recoveryVerifier } from "./recovery-wasm.mjs";

export { default, Registration } from "./entry.mjs";

const certify = recoveryVerifier(wasm);

export class Recovery extends RecoveryObject {
  constructor(ctx, env) {
    super(ctx, env, certify);
  }
}
