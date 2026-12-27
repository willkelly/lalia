// One call of the rules in Rust, `backend/service`: an operation and its bytes
// in, "holds", "sign" or "refused" and its bytes out.
const ops = ["start", "ask", "join", "change", "read", "signed", "newest", "listed", "device", "by key", "sealed", "founder",
  "people", "let bridge in", "bridges", "line", "check house", "let house in"];

export function load(module) {
  const rules = new WebAssembly.Instance(module).exports;
  return (op, ...parts) => {
    const size = parts.reduce((sum, part) => sum + part.length, 0);
    let at = rules.input(size);
    for (const part of parts) {
      new Uint8Array(rules.memory.buffer, at, part.length).set(part);
      at += part.length;
    }
    const length = rules.call(ops.indexOf(op));
    const output = new Uint8Array(rules.memory.buffer, rules.output(), length).slice();
    return { kind: ["holds", "sign", "refused"][output[0]], data: output.subarray(1) };
  };
}
