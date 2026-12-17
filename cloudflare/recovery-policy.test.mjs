import assert from "node:assert/strict";
import test from "node:test";
import { step } from "./recovery-policy.mjs";

const start = 1800000000123;
const day = 86400000;
const id = digit => digit.repeat(64);
const scope = { network: id("1"), account: id("2"), authority: id("3") };
const target = { ...scope, attempt: 1, binding: id("4") };
const begin = Object.freeze({
  ...target, kind: "begin", now: start, device: id("5"), authorizer: "active_paired",
  replacement: id("6"), fresh_discord_match: true,
});
const finalize = { ...begin, kind: "finalize", now: start + 14 * day };
const cancel = {
  ...target, kind: "cancel", now: start, by: "signed_in_device", fresh_discord_match: true,
};
const recover = { ...scope, kind: "recover", now: start, old_code: true, successor: id("7") };

// Model a restart between committed events, including a lost first response.
function commit(previous, event, phase) {
  const { row, notice } = step(previous, Object.freeze(event));
  assert.equal(row.phase, phase);
  assert.deepEqual(notice, row);
  const saved = Object.freeze(JSON.parse(JSON.stringify(row)));
  assert.deepEqual(saved, row);
  assert.deepEqual(step(saved, event), { row: saved, notice: null });
  return saved;
}

for (const [authorizer, days] of [["original_root", 7], ["active_paired", 14]]) {
  test(`${authorizer} needs explicit finalization at or after ${days} full days`, () => {
    const request = { ...begin, authorizer };
    const due = start + days * day;
    const pending = commit(null, request, "pending");
    assert.deepEqual(pending, {
      ...target, device: request.device, authorizer, replacement: request.replacement,
      phase: "pending", started: start, eligible: due, changed: start,
    });
    for (const now of [start + 1, due - 1, due, due + 90 * day]) {
      assert.deepEqual(step(pending, { ...request, now }), { row: pending, notice: null });
      assert.equal(step(pending, { ...request, kind: "tick", now }), null);
      const finish = { ...request, kind: "finalize", now };
      if (now < due) {
        assert.equal(step(pending, finish), null);
      } else {
        const result = commit(pending, finish, "finalized");
        assert.deepEqual(result, { ...pending, phase: "finalized", changed: now });
        assert.deepEqual(step(result, { ...request, now }), { row: result, notice: null });
      }
    }
  });
}

test("begin and finalize each require fresh matching Discord and an eligible device", () => {
  const pending = commit(null, begin, "pending");
  for (const invalid of [
    { fresh_discord_match: false }, { fresh_discord_match: undefined }, { fresh_discord_match: 1 },
    { authorizer: "revoked" }, { authorizer: "root_successor" }, { authorizer: undefined },
    { device: "" }, { device: [begin.device] }, { network: null }, { account: 1 },
    { authority: undefined }, { binding: "" }, { binding: id("F") },
    { replacement: null }, { replacement: scope.authority },
    { attempt: 0 }, { attempt: 2 }, { attempt: 1.5 },
  ]) {
    assert.equal(step(null, { ...begin, ...invalid }), null);
    assert.equal(step(pending, { ...begin, ...invalid }), null);
    assert.equal(step(pending, { ...finalize, ...invalid }), null);
  }
  assert.equal(step(null, finalize), null);
  assert.equal(step(null, null), null);
});

test("only the exact pending request can retry or finalize, even after a long wait", () => {
  const pending = commit(null, begin, "pending");
  const finalized = commit(pending, finalize, "finalized");
  const now = start + 30 * day;
  for (const change of [
    { network: id("a") }, { account: id("a") }, { authority: id("a") },
    { attempt: 2 }, { binding: id("a") }, { device: id("a") },
    { authorizer: "original_root" }, { replacement: id("a") },
    { attempt: 2, binding: id("a"), authorizer: "original_root" },
  ]) {
    for (const row of [pending, finalized]) {
      assert.equal(step(row, { ...begin, ...change, now }), null);
      assert.equal(step(row, { ...finalize, ...change, now }), null);
    }
  }
});

test("bad service times, overflow, rollback and a shortened stored wait fail closed", () => {
  const pending = commit(null, begin, "pending");
  for (const now of [NaN, Infinity, -1, -0, 1.5, "1800000000123", undefined, 2 ** 53]) {
    assert.equal(step(null, { ...begin, now }), null);
    for (const event of [finalize, cancel, recover]) {
      assert.equal(step(pending, { ...event, now }), null);
    }
  }
  for (const event of [begin, finalize, cancel, recover]) {
    assert.equal(step(pending, { ...event, now: start - 1 }), null);
  }
  const last = Number.MAX_SAFE_INTEGER - 14 * day;
  assert.equal(step(null, { ...begin, now: last + 1 }), null);
  const edge = commit(null, { ...begin, now: last }, "pending");
  commit(edge, { ...finalize, now: Number.MAX_SAFE_INTEGER }, "finalized");
  assert.equal(step({ ...pending, eligible: start }, { ...finalize, now: start }), null);
});

test("a device needs a fresh Discord match to cancel; the old code works independently", () => {
  const pending = commit(null, begin, "pending");
  for (const fresh_discord_match of [undefined, false, "true", 1]) {
    const event = { ...cancel, fresh_discord_match };
    assert.equal(step(pending, event), null);
    commit(pending, { ...event, by: "old_code" }, "cancelled");
  }
});

test("either cancellation proof wins until finalization commits, including at the deadline", () => {
  const pending = commit(null, begin, "pending");
  for (const by of ["signed_in_device", "old_code"]) {
    for (const now of [start, finalize.now - 1, finalize.now, finalize.now + day]) {
      const cancelled = commit(pending, { ...cancel, by, now }, "cancelled");
      const later = Math.max(now, finalize.now);
      assert.equal(step(cancelled, { ...finalize, now: later }), null);
      assert.deepEqual(step(cancelled, { ...begin, now: later }), { row: cancelled, notice: null });
      const finalized = commit(pending, { ...finalize, now: later }, "finalized");
      assert.equal(step(finalized, { ...cancel, by, now: later }), null);
    }
  }
});

test("a new attempt after cancellation starts from zero and fences old requests", () => {
  const pending = commit(null, begin, "pending");
  const cancelled = commit(pending, { ...cancel, now: finalize.now }, "cancelled");
  const next = { ...begin, attempt: 2, binding: id("8"), now: finalize.now };
  for (const change of [{ attempt: 1 }, { attempt: 3 }, { binding: begin.binding }, { now: start }]) {
    assert.equal(step(cancelled, { ...next, ...change }), null);
  }
  const second = commit(cancelled, next, "pending");
  assert.equal(step(second, { ...next, kind: "finalize" }), null);
  const closed = commit(second, {
    ...cancel, attempt: next.attempt, binding: next.binding, now: next.now,
  }, "cancelled");
  for (const row of [second, closed]) {
    for (const event of [begin, finalize, cancel]) {
      assert.equal(step(row, { ...event, now: next.now + 20 * day }), null);
    }
  }
});

test("cancellation targets the exact request; offline recovery instead targets its authority", () => {
  const pending = commit(null, begin, "pending");
  for (const event of [cancel, recover]) {
    assert.equal(step(null, event), null);
    for (const field of ["network", "account", "authority"]) {
      assert.equal(step(pending, { ...event, [field]: id("a") }), null);
    }
  }
  for (const change of [
    { by: undefined }, { by: "discord" }, { by: "revoked_device" }, { attempt: 2 }, { binding: id("b") },
  ]) assert.equal(step(pending, { ...cancel, ...change }), null);
  for (const change of [
    { old_code: false }, { old_code: "true" }, { successor: undefined }, { successor: scope.authority },
  ]) assert.equal(step(pending, { ...recover, ...change }), null);

  for (const now of [start, finalize.now, finalize.now + day]) {
    const superseded = commit(pending, { ...recover, now }, "superseded");
    assert.equal(superseded.successor, recover.successor);
    const later = now + 30 * day;
    assert.equal(step(superseded, { ...recover, now: later, successor: id("9") }), null);
    assert.equal(step(superseded, { ...finalize, now: later }), null);
    assert.equal(step(superseded, { ...begin, attempt: 2, binding: id("8"), now: later }), null);
  }
  const finalized = commit(pending, finalize, "finalized");
  assert.equal(step(finalized, { ...recover, now: finalize.now }), null);
});
