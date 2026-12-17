// A verification step ended without a verdict. The caller must continue
// from the saved checks before attempting any operation or login consumption.
export class MoreRecoveryChecks extends Error {}

// Supply a locally built CompiledWasm module, never code from the request.
// Instantiate per call. The second argument comes only from DO storage;
// peer JSON can neither supply nor read verified signature fingerprints.
export function recoveryVerifier(module) {
  if (WebAssembly.Module.imports(module).length) throw new TypeError("Unexpected recovery verifier imports");
  const encoder = new TextEncoder();
  const decoder = new TextDecoder("utf-8", { fatal: true });
  const fits = (value, limit) => {
    const text = JSON.stringify(value);
    return text.length <= limit && encoder.encode(text).length <= limit;
  };
  return (input, checks) => {
    // Leave room to check a retained directory again with BOTH the newly
    // verified frontier and an original request frontier. Never advance to
    // evidence too large to retrieve or to use for old-code cancellation.
    const { pin, directory, frontier } = input.proof ?? {};
    if (!fits({ pin, directory }, 10 * 1024 * 1024) || !fits(frontier ?? [], 512 * 1024)) return null;
    const text = JSON.stringify(input);
    if (text.length > 12 * 1024 * 1024) return null;
    const message = encoder.encode(text);
    try {
      const api = new WebAssembly.Instance(module).exports;
      const { memory, recovery_input, recovery_verify, recovery_output } = api;
      const start = recovery_input(message.length);
      if (!start) return null;
      new Uint8Array(memory.buffer, start, message.length).set(message);
      if (checks) {
        const prior = checks.load();
        const count = prior.reduce((size, bytes) => size + bytes.byteLength / 32, 0);
        let at = api.recovery_checks(count);
        if (!at) throw new Error("Invalid recovery checkpoint size");
        for (const bytes of prior) {
          new Uint8Array(memory.buffer, at, bytes.byteLength).set(new Uint8Array(bytes));
          at += bytes.byteLength;
        }
      }
      const length = recovery_verify(checks?.reserved === true);
      if (!length) return null;
      if (checks) {
        const size = api.recovery_count() * 32;
        const offset = api.recovery_checked();
        const verified = memory.buffer.slice(offset, offset + size);
        if (length === -1) checks.stage(verified);
        else checks.complete(verified);
      }
      if (length === -1) throw new MoreRecoveryChecks("Continue recovery verification");
      // Verification may grow memory, invalidating the original buffer.
      const bytes = new Uint8Array(memory.buffer, recovery_output(), length);
      const facts = JSON.parse(decoder.decode(bytes));
      return fits(facts.frontier, 512 * 1024) ? facts : null;
    } catch (error) {
      // A trapped instance must never return facts or prevent verification
      // of a different proof (notably the retained cancellation evidence).
      if (error instanceof WebAssembly.RuntimeError) return null;
      throw error;
    }
  };
}
