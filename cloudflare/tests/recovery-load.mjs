// Opt-in local workerd load check. See doc/recovery.md for the signed
// synthetic input generator. No external requests or real account data.
import assert from "node:assert/strict";
import { createPrivateKey, createPublicKey, sign } from "node:crypto";
import { readFileSync } from "node:fs";
import test from "node:test";
import { recoveryVerifier } from "../recovery-wasm.mjs";
import { recoveryRuntime } from "./recovery-runtime.mjs";

test("a large signed directory advances in bounded steps and rechecks changed wires", async t => {
  const { LALIA_RECOVERY_LOAD, LALIA_RECOVERY_WASM } = process.env;
  const { network, account, proof, tip, baseTip, service } = JSON.parse(readFileSync(LALIA_RECOVERY_LOAD));
  const runtime = await recoveryRuntime(t, LALIA_RECOVERY_WASM, { loadFixture: true });
  assert.equal(runtime.service, service);
  const operation = { kind: "advance", network, account };
  const genesis = { pin: proof.pin, directory: { ...proof.directory, changes: [] } };
  const verify = recoveryVerifier(new WebAssembly.Module(readFileSync(LALIA_RECOVERY_WASM)));
  const { enrollment, current_tip: genesisTip, uploaders: { authority, devices } } = verify({
    operation: { ...operation, kind: "observe" }, proof: genesis, saved: [], service,
  });
  // The Rust fixture was enrolled offline. Recreate its private association
  // in synthetic D1, then exercise the first upload through the account route
  // on a separate object with no stored directory or warm checks.
  const upload = { ...operation, membership: network, proof };
  await runtime.routed(upload, "advance", 403);
  const db = runtime.db;
  await db.batch([
    db.prepare(`INSERT INTO recovery_challenges(sessionId,discordId,service,nonce,signature)
      SELECT 'fixture',discordId,?,'fixture','unused' FROM user WHERE id='owner'`).bind(service),
    db.prepare(`INSERT INTO recovery_enrollments(network,root,revision,service,proof,nonce,link,signature,discordId,sessionId)
      SELECT 'fixture','fixture',?,?,'unused','fixture',?,'unused',discordId,'fixture' FROM user WHERE id='owner'`)
      .bind(enrollment.revision, service, enrollment.link),
  ]);
  let step = await runtime.routed(upload, "advance");
  assert.ok(step.resume);
  let steps = 1;
  while (step.resume) {
    assert.ok(++steps <= 41);
    step = await runtime.routed({ ...upload, proof: step }, "advance");
  }
  assert.equal(step, true);
  assert.deepEqual(await runtime.routed({ kind: "catch_up", network, account }, "catch_up"), proof);
  async function authorize(device = null, target = baseTip) {
    // Independent signers: fixture::key(70) for the code, key(41) for the device.
    const key = createPrivateKey({ type: "pkcs8", format: "der",
      key: Buffer.concat([Buffer.from("302e020100300506032b657004220420", "hex"), Buffer.alloc(32, device ? 41 : 70)]) });
    assert.equal(Buffer.from(createPublicKey(key).export({ format: "jwk" }).x, "base64url").toString("hex"),
      device ? devices[device] : authority);
    const challenge = await runtime.call({ kind: "advance_challenge" });
    const actor = device ? "01" + device : "00";
    const signature = sign(null, Buffer.concat([
      Buffer.from("lalia/recovery/advance-proof\0"),
      Buffer.from(challenge.signature + network + account + authority + actor + network + target, "hex"),
    ]), key).toString("hex");
    return { network, account, authority, device, membership: network, tip: target, challenge, signature };
  }
  const authorization = await authorize();
  const times = [];
  const advance = async (evidence, actor) => {
    const start = performance.now();
    const reply = await runtime.call({ ...operation, authorization: actor }, evidence);
    times.push(Math.round(performance.now() - start));
    return reply;
  };
  const { changes } = proof.directory;
  assert.equal(changes.length, 2000);
  const [last] = changes.splice(changes.findLastIndex(change => change.action.Device), 1);
  assert.ok(last.action.Device);
  assert.deepEqual(await runtime.call(operation, proof), { result: false, tip: null, working: 0 });
  // A signup signature cannot reserve a large first upload. Start with
  // the original one-member view before testing subsequent growth.
  assert.deepEqual(await runtime.call({ ...operation, authorization }, proof),
    { result: false, tip: null, working: 0 });
  const initial = await runtime.call({ ...operation, authorization: await authorize(null, genesisTip) }, genesis);
  assert.equal(initial.result, true);
  assert.deepEqual(await runtime.call({ ...operation, authorization }, proof),
    { result: false, tip: initial.tip, working: 0 });
  assert.equal(await runtime.call({ ...operation, kind: "confirm_view" }, genesis), true);
  let view = await advance(proof, authorization);
  assert.ok(view.result.resume);
  let count = view.working - 256;
  assert.ok(count > 0);
  const first = view.result;
  assert.deepEqual(await runtime.call({ ...operation, authorization }, proof),
    { result: false, tip: initial.tip, working: view.working });
  while (view.result.resume) {
    assert.equal(view.tip, initial.tip);
    assert.equal(view.working, count + 256);
    count = view.working;
    // Replace a live upload twice. Both owners must gain a full step,
    // and a displaced token must never resume the other owner's proof.
    if (times.length === 1 || times.length === 2) {
      const prior = view.result;
      view = await advance(proof, await authorize(times.length === 1 ? Object.keys(devices)[0] : null));
      assert.ok(view.result.resume);
      assert.equal((await runtime.call(operation, prior)).result, false);
    } else {
      view = await advance(view.result);
    }
  }
  assert.equal(view.result, true);
  assert.equal(view.working, 0);
  assert.equal(view.tip, baseTip);
  const cold = times.splice(0);
  assert.equal((await runtime.call(operation, first)).result, false);
  const delta = { base: view.tip, changes: [last] };
  assert.deepEqual(await advance(delta), { result: true, tip, working: 0 });
  changes.push(last);
  // An unchanged ID cannot bless a changed signature on an old record.
  const bytes = changes[0].wire;
  bytes[bytes.length - 1] ^= 1;
  assert.deepEqual(await advance(proof), { result: false, tip, working: 0 });
  bytes[bytes.length - 1] ^= 1;
  changes.pop();
  assert.deepEqual(await advance(proof), { result: false, tip, working: 0 });
  changes.push(last);
  assert.deepEqual(await advance(proof), { result: true, tip, working: 0 });
  t.diagnostic(JSON.stringify({
    bytes: Buffer.byteLength(JSON.stringify(proof)), deltaBytes: Buffer.byteLength(JSON.stringify(delta)),
    coldSteps: cold.length, discordSteps: steps,
    maxColdStepMs: Math.max(...cold), warmMs: times,
  }));
});
