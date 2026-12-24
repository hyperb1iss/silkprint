import { createHash } from 'node:crypto';
import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import type { NextConfig } from 'next';

const isGitHubPages = process.env.GITHUB_PAGES === 'true';
const basePath = isGitHubPages ? '/silkprint' : '';

/** Tells one build of the engine from the next, so a cached one is never mixed with newer code. */
function engineVersion(): string {
  const wasm = join(__dirname, 'public/wasm/silkprint_wasm_bg.wasm');
  if (!existsSync(wasm)) return 'missing';
  return createHash('sha256').update(readFileSync(wasm)).digest('hex').slice(0, 12);
}

const nextConfig: NextConfig = {
  output: isGitHubPages ? 'export' : undefined,
  basePath,
  env: {
    NEXT_PUBLIC_BASE_PATH: basePath,
    NEXT_PUBLIC_ENGINE_VERSION: engineVersion(),
  },
  turbopack: {
    root: __dirname,
  },
};

export default nextConfig;
