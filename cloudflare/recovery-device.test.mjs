import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { recoveryDevice } from "./recovery-device.mjs";

const { cases: [{ request, cancel }] } = JSON.parse(readFileSync(
  new URL("../doc/vectors/recovery-service.json", import.meta.url)));
const { network, account } = request;
const operation = { kind: "cancel", request, by: "old_code", signature: cancel.old_code };
const body = { kind: "cancel_code", network, account, operation };
const url = "https://auth.example.org/recovery/device";
const post = (fields, headers, target = url) => new Request(target, {
  method: "POST", headers: { "Content-Type": "application/json", ...headers }, body: JSON.stringify(fields),
});

test("only the code holder's cancellation can use the sessionless operation route", async () => {
  for (const invalid of [
    post(body, { Origin: new URL(url).origin }), post(body, { Cookie: "test=1" }),
    post(body, { Authorization: "test" }), post(body, {}, url + "?test"), post(body, {}, url.replace("https:", "http:")),
    post({ ...body, proof: {} }), post({ ...body, login: {} }),
    post({ ...body, network: account }), post({ ...body, account: network }),
    post({ ...body, operation: { ...operation, by: "signed_in_device" } }),
    ...["begin", "finalize", "recover"].map(kind => post({ ...body, operation: { ...operation, kind } })),
  ]) {
    assert.equal((await recoveryDevice(invalid, assert.fail)).status, 400);
  }
  const denied = await recoveryDevice(post(body), () => ({ apply: () => null }));
  assert.equal(denied.status, 403);
  const accepted = await recoveryDevice(post(body), scope => {
    assert.deepEqual(scope, { network, account });
    return {
      apply(submitted, proof, trusted) {
        assert.deepEqual(submitted, operation);
        assert.equal(proof, null);
        assert.deepEqual(trusted, { now: 123 });
        return { id: 42, row: { phase: "cancelled" }, signature: "receipt" };
      },
    };
  }, () => 123);
  assert.equal(accepted.headers.get("Cache-Control"), "no-store");
  assert.deepEqual(await accepted.json(), { row: { phase: "cancelled" }, signature: "receipt" });
});
