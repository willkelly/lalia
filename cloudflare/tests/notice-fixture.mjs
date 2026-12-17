// Exercise the notice build hooks in the fixture's own working directory.
import { copyFileSync, writeFileSync } from "node:fs";
import { archiveDeclaration, chunkModules, deployment, revision, sourceArchive, sourceLink, stamp,
  verifierInputs } from "../notices.mjs";

const source = revision();
const modules = chunkModules(new Map([
  ["index.js", ["entry.mjs", "node_modules/@cloudflare/vite-plugin/main.js", "\0rolldown/runtime.js",
    "\0virtual:cloudflare/worker-entry"]],
  ["assets/lazy.js", ["node_modules/app/node_modules/@cloudflare/vite-plugin/main.js"]],
]));
const worker = ".cloudflare/output/v1/workers/default";
if (process.env.TEST_CREDIT === "1") modules["assets/lazy.js"].push("node_modules/zod/main.js");
const entry = `${worker}/bundle/index.js`;
let verifier;
if (process.env.TEST_VERIFIER === "1") {
  const wasm = process.env.LALIA_RECOVERY_WASM;
  verifier = verifierInputs(wasm).stamp;
  const asset = "assets/lalia_core-fixture.wasm";
  copyFileSync(wasm, `${worker}/bundle/${asset}`);
  modules["index.js"].push("recovery-entry.mjs");
  writeFileSync(`${worker}/worker.config.json`, JSON.stringify({
    exports: { Recovery: {} }, manifest: { modules: { [asset]: { type: "wasm" } } },
  }));
}
// Serve the fixture's actual archive so the release check can download it
// in Miniflare before it starts exercising registration.
const path = sourceLink(source, verifier);
writeFileSync(entry, `
export class Registration {}
export default {
  fetch(request) {
    if (new URL(request.url).pathname !== "${path}") {
      return new Response(null, { status: 404, headers: { "Cache-Control": "no-store" } });
    }
    return new Response(Uint8Array.fromBase64(__LALIA_SOURCE_BASE64__), { headers: {
      "Cache-Control": "public, max-age=31536000, immutable",
      "Content-Type": "application/gzip",
      "Content-Disposition": 'attachment; filename="${path.split("/").at(-1)}"',
      "X-Content-Type-Options": "nosniff",
    } });
  },
};
` + archiveDeclaration(sourceArchive(source, modules, verifier)));
writeFileSync(stamp, JSON.stringify(deployment(source, modules, verifier)));
