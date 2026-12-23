// One isolated instance per confirmation. Only return the public key
// and ciphertexts. Nothing in the instance is saved across requests.
export function sealRemoval(module, { network, tip, account, devices, recovery }, device) {
  const { memory, rekey_input, rekey_seal } = new WebAssembly.Instance(module).exports;
  const survivors = devices.filter(d => d.device !== device);
  const ids = [network, tip, account, device, recovery.salt, recovery.scope, recovery.recipient,
    ...survivors.flatMap(d => [d.device, d.recipient])];
  const n = survivors.length;
  if (devices.length !== n + 1 || !ids.every(id => typeof id === "string" && /^[a-f0-9]{64}$/.test(id))) {
    throw new Error("Invalid device list");
  }
  try {
    const start = rekey_input(n);
    if (!start) throw new Error("Invalid number of devices");
    new Uint8Array(memory.buffer, start, ids.length * 32).set(Uint8Array.fromHex(ids.join("")));
    const random = new Uint8Array(memory.buffer, start + ids.length * 32, (n + 2) * 32);
    // WebCrypto accepts at most 65,536 bytes per call.
    for (let i = 0; i < random.length; i += 65536) crypto.getRandomValues(random.subarray(i, i + 65536));
    const out = rekey_seal();
    if (!out) throw new Error("Invalid recipient");
    return {
      network, account, tip, device,
      public: new Uint8Array(memory.buffer, out, 32).toHex(),
      recovery: new Uint8Array(memory.buffer, out + 32, 80).toHex(),
      wraps: new Uint8Array(memory.buffer, out + 112, n * 112).toHex(),
    };
  } finally {
    new Uint8Array(memory.buffer).fill(0);
  }
}
