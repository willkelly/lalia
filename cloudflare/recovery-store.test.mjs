import assert from "node:assert/strict";
import test from "node:test";
import { binding, signNotice, verifyNotice } from "./recovery-proof.mjs";
import { RecoveryStore } from "./recovery-store.mjs";
import { recoveryStorage } from "./tests/recovery-storage.mjs";

const id = digit => digit.repeat(64);
const scope = { network: id("1"), account: id("2"), authority: id("3") };
const target = { ...scope, attempt: 1, binding: id("4") };
const start = 1800000000123;
const due = start + 7 * 86400000;
const begin = {
  ...target, kind: "begin", now: start, device: id("5"), authorizer: "original_root",
  replacement: id("6"), fresh_discord_match: true,
};
const finalize = { ...begin, kind: "finalize", now: due };
const cancel = {
  ...target, kind: "cancel", now: due, by: "signed_in_device", fresh_discord_match: true,
};
const oldCode = { ...target, kind: "cancel", now: due, by: "old_code" };
const recover = { ...scope, kind: "recover", now: due, old_code: true, successor: id("7") };

function fixture(t) {
  const storage = recoveryStorage(t);
  const f = {
    storage,
    calls: [],
    current: () => true,
    async sign(row, pendingSignature) {
      f.calls.push({ row, pendingSignature });
      return f.calls.length.toString(16).padStart(128, "0");
    },
    restart() {
      f.store = new RecoveryStore(storage, (...args) => f.sign(...args), event => f.current(event));
    },
    // Stop just one phase inside the signer. Other events can run to commit.
    pause(phase) {
      const gate = Promise.withResolvers();
      const sign = f.sign;
      f.sign = async (row, pendingSignature) => {
        const signature = await sign(row, pendingSignature);
        if (row.phase === phase) await gate.promise;
        return signature;
      };
      return gate.resolve;
    },
  };
  f.restart();
  return f;
}

function checkOutbox(store, ...expected) {
  for (const item of expected) {
    assert.deepEqual(store.nextNotification(), item);
    store.acknowledge(item.id);
  }
  assert.equal(store.nextNotification(), null);
}

test("every committed phase reopens with the service key after restart", async t => {
  const keys = await crypto.subtle.generateKey("Ed25519", true, ["sign", "verify"]);
  const service = new Uint8Array(await crypto.subtle.exportKey("raw", keys.publicKey)).toHex();
  const request = {
    ...scope, device: begin.device, tip: id("9"), signer: id("a"), root: id("b"),
    replacement: begin.replacement, recipient: id("c"), wraps: id("d"), attempt: 1,
  };
  const digest = await binding(request);
  for (const terminal of [finalize, cancel, oldCode, recover]) {
    const f = fixture(t);
    f.sign = (row, pending) => signNotice(row, keys.privateKey, pending);
    await f.store.apply({ ...begin, binding: digest });
    f.restart();
    const pending = f.store.pending(request);
    await verifyNotice(request, { row: pending.row, signature: pending.signature }, service);
    await f.store.apply({ ...terminal, binding: digest });
    f.restart();
    const { row, signature } = f.store.latest(request);
    assert.notEqual(row.phase, "pending");
    await verifyNotice(request, { row, signature }, service,
      terminal === finalize ? pending.signature : undefined);
  }
});

test("concurrent duplicates, lost replies and restarts sign and enqueue each phase once", async t => {
  const f = fixture(t);
  for (const event of [null, { ...begin, account: [] }, { ...begin, fresh_discord_match: false }, finalize]) {
    assert.equal(await f.store.apply(event), null);
  }
  const [pending, duplicate] = await Promise.all([
    f.store.apply(begin), f.store.apply({ ...begin, now: start + 1 }),
  ]);
  assert.equal(pending.row.phase, "pending");
  assert.deepEqual(duplicate, pending);
  assert.deepEqual(f.store.latest(scope), pending);
  assert.equal(f.store.successor(scope), null);
  f.restart();
  assert.deepEqual(await f.store.apply(begin), pending);
  assert.equal(await f.store.apply({ ...finalize, now: due - 1 }), null);
  assert.equal(await f.store.apply({ ...finalize, binding: id("9") }), null);
  const [finished, retry] = await Promise.all([
    f.store.apply(finalize), f.store.apply({ ...finalize, now: due + 1 }),
  ]);
  assert.equal(finished.row.phase, "finalized");
  assert.deepEqual(retry, finished);
  assert.deepEqual(f.store.nextNotification(), pending);
  f.restart();
  checkOutbox(f.store, pending, finished);
  f.restart();
  f.current = event => event.authority === begin.replacement;
  assert.equal(f.store.successor(scope), begin.replacement);
  assert.deepEqual(f.store.latest(scope), finished);
  assert.deepEqual(await f.store.apply(finalize), finished);
  assert.equal(await f.store.apply({ ...finalize, fresh_discord_match: false }), null);
  assert.equal(await f.store.apply({ ...finalize, binding: id("a") }), null);
  assert.deepEqual(await f.store.apply({ ...begin, now: due }), pending);
  assert.equal(await f.store.apply(cancel), null);
  assert.equal(await f.store.apply(recover), null);
  assert.equal(f.store.nextNotification(), null);
  assert.deepEqual(f.calls, [
    { row: pending.row, pendingSignature: undefined },
    { row: finished.row, pendingSignature: pending.signature },
  ]);

  const next = { ...begin, now: due, authority: begin.replacement, binding: id("8"), replacement: id("9") };
  assert.equal(await f.store.apply({ ...next, authority: id("a") }), null);
  assert.equal((await f.store.apply(next)).row.phase, "pending");
  assert.deepEqual(f.store.latest(scope), finished);
});

for (const [event, phase] of [[cancel, "cancelled"], [oldCode, "cancelled"], [recover, "superseded"]]) {
  test(`${event.by ?? "offline recovery"} can commit while finalize is signing`, async t => {
    const f = fixture(t);
    const pending = await f.store.apply(begin);
    const release = f.pause("finalized");
    const finish = f.store.apply(finalize);
    assert.equal(f.calls.at(-1).row.phase, "finalized");
    assert.deepEqual(f.store.latest(scope), pending);
    assert.equal(f.store.successor(scope), null);
    const [winner, duplicate] = await Promise.all([f.store.apply(event), f.store.apply(event)]);
    assert.equal(winner.row.phase, phase);
    assert.deepEqual(duplicate, winner);
    release();
    assert.equal(await finish, null);
    f.restart();
    assert.deepEqual(f.store.latest(scope), winner);
    assert.equal(f.store.successor(scope), event.successor ?? null);
    assert.equal(await f.store.apply(finalize), null);
    assert.deepEqual(await f.store.apply(event), winner);
    checkOutbox(f.store, pending, winner);
    assert.deepEqual(f.calls.map(call => call.pendingSignature),
      [undefined, pending.signature, undefined]);
  });
}

test("a competing begin and a late cancellation cannot replace committed results", async t => {
  const f = fixture(t);
  const [pending, other] = await Promise.all([
    f.store.apply(begin), f.store.apply({ ...begin, binding: id("a"), device: id("b") }),
  ]);
  assert.equal(pending.row.binding, begin.binding);
  assert.equal(other, null);
  const release = f.pause("cancelled");
  const late = f.store.apply(cancel);
  const finished = await f.store.apply(finalize);
  release();
  assert.equal(await late, null);
  assert.equal(f.store.successor(scope), begin.replacement);
  checkOutbox(f.store, pending, finished);
});

test("matching attempt numbers in other networks or accounts have independent histories", async t => {
  const f = fixture(t);
  const otherNetwork = { ...begin, network: id("a"), binding: id("b") };
  const otherAccount = { ...begin, account: id("c"), binding: id("d") };
  const pending = await f.store.apply(begin);
  const second = await f.store.apply(otherNetwork);
  const third = await f.store.apply(otherAccount);
  const finished = await f.store.apply(finalize);
  f.restart();
  assert.deepEqual(f.store.latest(otherNetwork), second);
  assert.deepEqual(f.store.pending(otherAccount), third);
  assert.equal(f.store.successor(otherAccount), null);
  assert.deepEqual(f.store.latest(scope), finished);
  checkOutbox(f.store, pending, second, third, finished);
});

test("an old supersession signature cannot attach to a new attempt in the same millisecond", async t => {
  const f = fixture(t);
  const pending = await f.store.apply({ ...begin, now: due });
  const release = f.pause("superseded");
  const stale = f.store.apply(recover);
  const cancelled = await f.store.apply(oldCode);
  const next = { ...begin, now: due, attempt: 2, binding: id("a") };
  const second = await f.store.apply(next);
  assert.equal(f.calls.at(-1).pendingSignature, undefined);
  release();
  assert.equal(await stale, null);
  assert.equal(await f.store.apply(oldCode), null);
  assert.equal(await f.store.apply({ ...begin, now: due }), null);
  assert.deepEqual(f.store.pending(begin), pending);
  assert.deepEqual(f.store.latest(scope), second);
  const superseded = await f.store.apply(recover);
  assert.equal(superseded.row.binding, second.row.binding);
  assert.equal(superseded.row.attempt, second.row.attempt);
  checkOutbox(f.store, pending, cancelled, second, superseded);
});

test("the verified chain and binding must remain current through commit", async t => {
  const f = fixture(t);
  const pending = await f.store.apply(begin);
  const release = f.pause("finalized");
  const facts = { ...finalize };
  const finish = f.store.apply(facts);
  facts.binding = id("9");
  f.current = event => event.binding === facts.binding;
  release();
  assert.equal(await finish, null);
  assert.equal(await f.store.apply(finalize), null);
  assert.equal(f.calls.length, 2);
  assert.equal(f.store.successor(scope), null);
  checkOutbox(f.store, pending);
});

test("signing and commit failures expose no result, authority edge or notification", async t => {
  const f = fixture(t);
  const pending = await f.store.apply(begin);
  const sign = f.sign;
  f.sign = async () => { throw new Error("signing failed"); };
  await assert.rejects(f.store.apply(finalize), /signing failed/);
  for (const invalid of [undefined, "0".repeat(127), "A".repeat(128), ["0".repeat(128)]]) {
    f.sign = async () => invalid;
    await assert.rejects(f.store.apply(finalize), /Invalid recovery notice signature/);
  }
  f.sign = sign;
  f.storage.failCommit = true;
  await assert.rejects(f.store.apply(finalize), /commit failed/);
  f.restart();
  assert.deepEqual(f.store.latest(scope), pending);
  assert.equal(f.store.successor(scope), null);
  checkOutbox(f.store, pending);
  f.storage.failCommit = false;
  const finished = await f.store.apply(finalize);
  assert.equal(finished.row.phase, "finalized");
  checkOutbox(f.store, finished);
});
