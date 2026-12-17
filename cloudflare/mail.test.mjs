import assert from "node:assert/strict";
import test from "node:test";
import { sendReset } from "./mail.mjs";

test("reset mail goes only to a verified account with username sign-in", async () => {
  const sent = [];
  const env = {
    PUBLIC_ORIGIN: "https://auth.example.org", RESET_FROM: "accounts@example.org",
    EMAIL: { send: item => sent.push(item) },
  };
  const user = { email: "user@example.org", emailVerified: true, username: "river" };
  const data = { user, token: "test+token", url: "https://elsewhere.example.com" };
  await sendReset(env, { ...data, user: { ...user, emailVerified: false } });
  await sendReset(env, { ...data, user: { ...user, username: null } });
  assert.equal(sent.length, 0);
  await sendReset(env, data);
  assert.equal(sent.length, 1);
  assert.equal(sent[0].to, user.email);
  assert.ok(sent[0].text.includes(`${env.PUBLIC_ORIGIN}/account/reset#test%2Btoken`));
  assert.ok(!sent[0].text.includes(data.url));
});
