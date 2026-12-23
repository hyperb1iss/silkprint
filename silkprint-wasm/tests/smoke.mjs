// Renders through the built module, because code that panics only at runtime
// in a browser (a system clock read, say) still compiles for wasm32.
//
// Usage: node silkprint-wasm/tests/smoke.mjs <wasm-bindgen output directory>

import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const out = resolve(process.argv[2] ?? 'wasm-out');
const root = join(import.meta.dirname, '../..');

const silkprint = await import(pathToFileURL(join(out, 'silkprint_wasm.js')));
silkprint.initSync({ module: readFileSync(join(out, 'silkprint_wasm_bg.wasm')) });

const fonts = join(root, 'fonts/core');
for (const file of readdirSync(fonts, { recursive: true })) {
  if (/\.(ttf|otf)$/.test(file)) silkprint.register_font(readFileSync(join(fonts, file)));
}

for (const name of ['full-features', 'tui-ultimate']) {
  const markdown = readFileSync(join(root, `tests/fixtures/${name}.md`), 'utf8');
  const pdf = Buffer.from(silkprint.render_pdf(markdown, 'silk-light'));
  assert.equal(pdf.subarray(0, 5).toString(), '%PDF-', name);
  console.log(`${name}: ${pdf.length} bytes`);
}

const diagram = '```mermaid\nflowchart LR\n  A --> B\n```\n';
assert.match(silkprint.render_to_typst(diagram, 'silk-light'), /#image\("\/__mermaid_/);
