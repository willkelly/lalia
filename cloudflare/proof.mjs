export function isId(value) {
  return typeof value === "string" && /^[0-9a-f]{64}$/.test(value);
}

export function isSignature(value) {
  return typeof value === "string" && /^[0-9a-f]{128}$/.test(value);
}

function bytes(hex) {
  return Uint8Array.from(hex.match(/../g), pair => Number.parseInt(pair, 16));
}

// WebCrypto implementations differ on weak Ed25519 keys. Exclude all
// small-order points (five y coordinates, disregarding the sign of x)
// and non-canonical y encodings before verifying possession.
function weak(key) {
  const y = key.slice();
  y[31] &= 127;
  const hex = Array.from(y, byte => byte.toString(16).padStart(2, "0")).join("");
  return hex === "00".repeat(32) || hex === "01" + "00".repeat(31)
    || hex === "26e8958fc2b227b045c3f489f2ef98f0d5dfac05d3c63339b13802886d53fc05"
    || hex === "c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac037a"
    || (y[0] >= 0xec && hex.slice(2) === "ff".repeat(30) + "7f");
}

export async function verifySignature(publicKey, signature, message) {
  if (!isId(publicKey) || !isSignature(signature)) return false;
  const raw = bytes(publicKey);
  if (weak(raw)) return false;
  try {
    const key = await crypto.subtle.importKey("raw", raw, "Ed25519", false, ["verify"]);
    return await crypto.subtle.verify("Ed25519", key, bytes(signature), message);
  } catch {
    // An invalid point can be rejected on import or during verification.
    return false;
  }
}

export async function verify(body, kind, origin, now) {
  const { attempt, endpoint, issued_at, signature, code } = body ?? {};
  const finish = kind === "finish";
  if (!isId(attempt) || !isId(endpoint) || !Number.isSafeInteger(issued_at)
      || !isSignature(signature)
      || (finish && (typeof code !== "string" || !/^[0-9]{8}$/.test(code)))
      || Object.keys(body).length !== (finish ? 5 : 4)) return "invalid_request";
  if (Math.abs(Math.floor(now / 1000) - issued_at) > 300) return "clock_skew";
  const message = new TextEncoder().encode(
    `lalia/registration/${kind}\n${origin}\n${attempt}\n${endpoint}\n${issued_at}\n`
      + (finish ? `${code}\n` : ""),
  );
  return await verifySignature(endpoint, signature, message) ? null : "invalid_proof";
}
