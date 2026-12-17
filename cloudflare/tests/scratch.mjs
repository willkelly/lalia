import { mkdtempSync, realpathSync } from "node:fs";
import { isAbsolute, join, relative, sep } from "node:path";

export function scratch(prefix) {
  const tmp = process.env.TMPDIR;
  const checkout = realpathSync(join(import.meta.dirname, "../.."));
  const path = tmp && isAbsolute(tmp) && realpathSync(tmp);
  if (!path || !relative(checkout, path).startsWith(`..${sep}`)) {
    throw new Error("Set TMPDIR to an absolute directory outside the checkout.");
  }
  return mkdtempSync(join(path, prefix));
}
