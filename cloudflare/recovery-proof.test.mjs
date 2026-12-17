import assert from "node:assert/strict";
import { createHash, createPrivateKey, createPublicKey, sign } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import test from "node:test";
import { step } from "./recovery-policy.mjs";
import {
  binding, signNotice, statusChallenge, verifyApproval, verifyNotice, verifyStatusRead,
} from "./recovery-proof.mjs";

// Independent Node/OpenSSL reference encoder. All seeds are public TEST
// values: one byte repeated 32 times. Only public fields go in the fixture.
const id = byte => Buffer.alloc(32, byte).toString("hex");
const raw = hex => Buffer.from(hex, "hex");
const day = 86400000;

function key(byte, x25519 = false) {
  const der = raw("302e020100300506032b65" + (x25519 ? "6e" : "70") + "04220420" + id(byte));
  const privateKey = createPrivateKey({ key: der, format: "der", type: "pkcs8" });
  const { x } = createPublicKey(privateKey).export({ format: "jwk" });
  return {
    public: Buffer.from(x, "base64url").toString("hex"),
    sign: message => sign(null, message, privateKey).toString("hex"),
    import: () => crypto.subtle.importKey("pkcs8", der, "Ed25519", false, ["sign"]),
  };
}

const service = key(1);
const authority = key(2);
const root = key(3);
const replacement = key(4);
const recipient = key(5, true);

function number(n) {
  const bytes = Buffer.alloc(8);
  bytes.writeBigUInt64BE(BigInt(n));
  return bytes;
}

function referenceBinding(r) {
  return createHash("sha256").update(Buffer.concat([
    Buffer.from("lalia/recovery/request\0"), raw(r.network), raw(r.account), raw(r.authority),
    raw(r.device), raw(r.tip), raw(r.signer), raw(r.root), raw(r.replacement), raw(r.recipient),
    raw(r.wraps), number(r.attempt),
  ])).digest("hex");
}

function signedNotice(row, suffix = Buffer.alloc(0)) {
  const message = Buffer.concat([
    Buffer.from(`lalia/recovery/${row.phase}\0`), raw(row.binding), number(row.started),
    number(row.eligible), number(row.changed), suffix,
  ]);
  return { row, signature: service.sign(message) };
}

function example(original) {
  const deviceKey = key(original ? 6 : 7);
  const request = {
    network: id(10), account: id(11), authority: authority.public, device: id(original ? 12 : 13),
    tip: id(14), signer: deviceKey.public, root: original ? root.public : id(0),
    replacement: replacement.public, recipient: recipient.public, wraps: id(15), attempt: 1,
  };
  const digest = referenceBinding(request);
  function approve(message) {
    const signatures = { device: deviceKey.sign(message), replacement: replacement.sign(message) };
    if (original) signatures.root = root.sign(message);
    return signatures;
  }
  const begin = approve(Buffer.concat([Buffer.from("lalia/recovery/begin\0"), raw(digest)]));
  const started = 1800000000123;
  const eligible = started + (original ? 7 : 14) * day;
  const pending = signedNotice({
    network: request.network, account: request.account, authority: request.authority,
    attempt: request.attempt, binding: digest, device: request.device,
    authorizer: original ? "original_root" : "active_paired", replacement: request.replacement,
    phase: "pending", started, eligible, changed: started,
  });
  const finalize = approve(Buffer.concat([
    Buffer.from("lalia/recovery/finalize\0"), raw(digest), raw(pending.signature),
  ]));
  const finalized = signedNotice({
    ...pending.row, phase: "finalized", changed: eligible + (original ? 0 : 1234),
  }, raw(pending.signature));
  const cancelMessage = Buffer.concat([
    Buffer.from("lalia/recovery/cancel\0"), raw(digest), raw(pending.signature),
  ]);
  const cancel = {
    old_code: authority.sign(Buffer.concat([cancelMessage, Buffer.of(0)])),
    signed_in_device: deviceKey.sign(Buffer.concat([cancelMessage, Buffer.of(1), raw(request.device)])),
    other: {
      signer: key(8).public, device: id(16),
      signature: key(8).sign(Buffer.concat([cancelMessage, Buffer.of(1), raw(id(16))])),
    },
  };
  return { request, binding: digest, begin, pending, cancel, finalize, finalized };
}

const vectors = { service: service.public, cases: [example(true), example(false)] };
const path = new URL("../doc/vectors/recovery-service.json", import.meta.url);
const json = JSON.stringify(vectors, null, 2) + "\n";
// Regenerate offline: node cloudflare/recovery-proof.test.mjs --write
if (process.argv[2] === "--write") writeFileSync(path, json);

test("the public cross-language vectors reproduce byte-for-byte", () => {
  assert.equal(readFileSync(path, "utf8"), json);
});

function certified({ network, account, authority, device, tip, signer, root }) {
  return { network, account, authority, device, tip, signer, root };
}

test("status reads bind the service, challenge, account, current code and reader", async () => {
  const issued = 1800000000456;
  const challenge = await statusChallenge(service.public, await service.import(), issued);
  assert.equal(challenge.signature, service.sign(Buffer.concat([
    Buffer.from("lalia/recovery/status-challenge\0"), raw(service.public), raw(challenge.nonce), number(issued),
  ])));
  const { network, account } = vectors.cases[0].request;
  const scope = { network, account, authority: authority.public };
  for (const device of [null, id(16)]) {
    const reader = device ? key(8) : authority;
    const facts = device ? { ...scope, device, signer: reader.public } : scope;
    const signature = reader.sign(Buffer.concat([
      Buffer.from("lalia/recovery/status-read\0"), raw(challenge.signature), raw(network), raw(account),
      raw(scope.authority), device ? raw("01" + device) : Buffer.of(0),
    ]));
    const body = { ...scope, device, challenge, signature };
    const verify = (read, actor = facts) => verifyStatusRead(service.public, read, actor, issued);
    assert.deepEqual(await verify(body), { nonce: challenge.nonce, expires: issued + 300000 });
    for (const field of ["network", "account", "authority", ...(device ? ["device"] : [])]) {
      const change = { [field]: id(99) };
      await assert.rejects(verify({ ...body, ...change }, { ...facts, ...change }), TypeError);
    }
    await assert.rejects(verify({ ...body, challenge: { ...challenge, nonce: id(99) } }), TypeError);
    await assert.rejects(verify({ ...body, signature: vectors.cases[0].cancel.old_code }), TypeError);
    await assert.rejects(verify({ ...body, extra: true }), TypeError);
  }
});

for (const vector of vectors.cases) {
  const { request, begin, pending, finalize, finalized } = vector;
  const current = certified(request);
  const { authorizer, started, eligible } = pending.row;

  test(`${authorizer}: approvals drive policy and both notices match the independent encoder`, async () => {
    assert.equal(await binding(request), vector.binding);
    const privateKey = await service.import();
    let row = null;
    for (const [kind, signatures, notice, previous] of [
      ["begin", begin, pending, undefined],
      ["finalize", finalize, finalized, pending.signature],
    ]) {
      const event = await verifyApproval(kind, request, signatures, current, previous);
      assert.equal(step(row, { ...event, now: notice.row.changed }), null);
      const result = step(row, { ...event, now: notice.row.changed, fresh_discord_match: true });
      assert.deepEqual(result.notice, notice.row);
      assert.equal(await signNotice(result.notice, privateKey, previous), notice.signature);
      row = await verifyNotice(request, notice, service.public, previous);
      assert.deepEqual(row, result.row);
    }
  });

  test(`${authorizer}: every certified fact and every byte field is bound`, async () => {
    const otherRole = authorizer === "original_root" ? "active_paired" : "original_root";
    await assert.rejects(verifyApproval("begin", request, begin, { ...current, authorizer: otherRole }));
    for (const name of Object.keys(current)) {
      for (const value of [undefined, id(255)]) {
        await assert.rejects(verifyApproval("begin", request, begin, { ...current, [name]: value }));
        await assert.rejects(verifyApproval("finalize", request, finalize,
          { ...current, [name]: value }, pending.signature));
      }
    }
    for (const name of Object.keys(request)) {
      const other = { ...request, [name]: name === "attempt" ? 2 : id(255) };
      assert.notEqual(await binding(other), vector.binding);
      await assert.rejects(verifyApproval("begin", other, begin, certified(other)));
      await assert.rejects(verifyNotice(other, pending, service.public));
    }
  });

  test(`${authorizer}: missing, swapped and replayed approvals fail closed`, async () => {
    for (const [kind, signatures, previous] of [
      ["begin", begin, undefined], ["finalize", finalize, pending.signature],
    ]) {
      for (const name of Object.keys(signatures)) {
        const missing = { ...signatures };
        delete missing[name];
        await assert.rejects(verifyApproval(kind, request, missing, current, previous));
        for (const invalid of [signatures[name].toUpperCase(), signatures[name].slice(2),
          name === "device" ? signatures.replacement : signatures.device]) {
          await assert.rejects(verifyApproval(kind, request,
            { ...signatures, [name]: invalid }, current, previous));
        }
      }
    }
    await assert.rejects(verifyApproval("begin", request, finalize, current));
    await assert.rejects(verifyApproval("cancel", request, begin, current));
    await assert.rejects(verifyApproval("begin", request, begin, current, pending.signature));
    await assert.rejects(verifyApproval("finalize", request, begin, current, pending.signature));
    for (const bad of [undefined, finalized.signature, pending.signature.toUpperCase()]) {
      await assert.rejects(verifyApproval("finalize", request, finalize, current, bad));
      await assert.rejects(verifyNotice(request, finalized, service.public, bad));
    }
  });

  test(`${authorizer}: signed notices enforce exact waits and phase times`, async () => {
    const privateKey = await service.import();
    for (const changes of [
      { eligible: eligible - 1 }, { eligible: eligible + 1 }, { changed: started + 1 },
      { phase: "cancelled", changed: started - 1, by: "old_code" },
      { phase: "superseded", changed: started - 1, successor: id(99) },
      { phase: "finalized", changed: eligible - 1 },
    ]) {
      const row = { ...pending.row, ...changes };
      const previous = row.phase === "finalized" ? pending.signature : undefined;
      const suffix = { cancelled: Buffer.of(0), superseded: raw(id(99)),
        finalized: raw(pending.signature) }[row.phase];
      await assert.rejects(signNotice(row, privateKey, previous));
      await assert.rejects(verifyNotice(request, signedNotice(row, suffix), service.public, previous));
    }
  });
}

test("the request is exact, canonical public data, including the full safe attempt range", async () => {
  const { request, begin } = vectors.cases[1];
  for (const attempt of [0, -1, -0, 1.5, 2 ** 53, NaN, Infinity, "1", true, null]) {
    await assert.rejects(binding({ ...request, attempt }));
  }
  const last = { ...request, attempt: Number.MAX_SAFE_INTEGER };
  assert.equal(await binding(last), referenceBinding(last));
  for (const value of [id(255).toUpperCase(), "ab", id(255) + "00", [id(0)], null, 0]) {
    await assert.rejects(binding({ ...request, wraps: value }));
  }
  await assert.rejects(binding({ ...request, replacement: request.authority }));
  await assert.rejects(binding({ ...request, authorizer: "original_root" }));
  await assert.rejects(verifyApproval("begin", request,
    { ...begin, root: vectors.cases[0].begin.root }, certified(request)));
});

test("a weak replacement key cannot prove possession even with a valid paired approval", async () => {
  const identity = "01" + "00".repeat(31);
  const request = { ...vectors.cases[1].request, replacement: identity };
  const message = Buffer.concat([Buffer.from("lalia/recovery/begin\0"), raw(referenceBinding(request))]);
  const signatures = { device: key(7).sign(message), replacement: identity + id(0) };
  await assert.rejects(verifyApproval("begin", request, signatures, certified(request)));
});

test("cancellation signs who cancelled; supersession signs the successor", async () => {
  const { request, pending } = vectors.cases[0];
  const privateKey = await service.import();
  const base = { ...pending.row, changed: pending.row.eligible + 1 };
  for (const [fields, suffix, altered] of [
    [{ phase: "cancelled", by: "old_code" }, Buffer.of(0), { by: "signed_in_device" }],
    [{ phase: "cancelled", by: "signed_in_device" }, Buffer.of(1), { by: "old_code" }],
    [{ phase: "superseded", successor: id(99) }, raw(id(99)), { successor: id(100) }],
  ]) {
    const row = { ...base, ...fields };
    const notice = signedNotice(row, suffix);
    assert.equal(await signNotice(row, privateKey), notice.signature);
    assert.deepEqual(await verifyNotice(request, notice, service.public), row);
    await assert.rejects(verifyNotice(request, { ...notice, row: { ...row, ...altered } }, service.public));
  }
});

test("only policy-shaped notices with safe times and phase-specific inputs can be signed", async () => {
  const { pending, finalized } = vectors.cases[0];
  const privateKey = await service.import();
  for (const change of [
    { phase: "begin" }, { authorizer: "revoked" }, { by: "old_code" }, { attempt: 0 },
    { binding: id(255).toUpperCase() }, { phase: "cancelled" }, { phase: "cancelled", by: "unknown" },
    { phase: "superseded" }, { phase: "superseded", successor: pending.row.authority },
    { phase: "superseded", successor: id(50), by: "old_code" },
  ]) await assert.rejects(signNotice({ ...pending.row, ...change }, privateKey));
  for (const started of [-0, -1, 1.5, Number.MAX_SAFE_INTEGER, Infinity]) {
    await assert.rejects(signNotice({
      ...pending.row, started, eligible: started + 7 * day, changed: started,
    }, privateKey));
  }
  await assert.rejects(signNotice(pending.row, privateKey, pending.signature));
  for (const previous of [undefined, id(1), pending.signature.toUpperCase()]) {
    await assert.rejects(signNotice(finalized.row, privateKey, previous));
  }
});

test("even valid service signatures cannot substitute row facts or skip pending verification", async () => {
  const { request, pending, finalized } = vectors.cases[0];
  for (const field of ["network", "account", "authority", "device", "replacement", "attempt", "binding"]) {
    const row = { ...pending.row, [field]: field === "attempt" ? 2 : id(255) };
    await assert.rejects(verifyNotice(request, signedNotice(row), service.public));
  }
  const paired = { ...pending.row, authorizer: "active_paired", eligible: pending.row.started + 14 * day };
  await assert.rejects(verifyNotice(request, signedNotice(paired), service.public));
  await assert.rejects(verifyNotice(request, pending, root.public));
  const other = vectors.cases[1].pending.signature;
  const wrongPending = signedNotice(finalized.row, raw(other));
  await assert.rejects(verifyNotice(request, wrongPending, service.public, other));
  const later = { ...finalized.row, changed: finalized.row.changed + 1 };
  await assert.rejects(verifyNotice(request, { ...finalized, row: later }, service.public, pending.signature));
});
