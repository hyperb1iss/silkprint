# The website

One page at <https://hyperb1iss.github.io/silkprint/>: what silkprint does, and an
editor that makes PDFs in the browser with the engine compiled to WebAssembly.
It is a static Next.js export, and every push to `main` deploys it.

```bash
just wasm        # from the root: builds the engine and copies the fonts here
pnpm install
pnpm dev         # http://localhost:7455
```

The engine and the fonts are build output, so git ignores them. Without
`just wasm`, everything but the editor works.

## Before you push

```bash
pnpm typecheck && pnpm lint
GITHUB_PAGES=true pnpm build && pnpm test
```

`pnpm test` opens the built site in Chrome the way GitHub Pages serves it, under
`/silkprint`. CI runs it on the build that it then deploys. Set `CHROME` to the
path of another browser if Chrome isn't installed.

Two things only break once the site is live:

- `src` and `fetch` don't know about `/silkprint`. Use `asset()` from
  `src/lib/assets.ts` for every file in `public/`.
- A deploy deletes the scripts of the one before. `src/lib/stale-page.ts` reloads
  pages that ask for them.

## Where things come from

| | |
|:--|:--|
| the themes | read from `../themes` during the build |
| `public/themes` | `scripts/theme-pages.sh`, after a theme changes |
| `public/reader` | copies of `../docs/img/reader` |
| `public/film` | 57 seconds of the film in the main README, without its titles |
| `src/lib/install.ts` | the ways to install silkprint |
