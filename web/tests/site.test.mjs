// Opens the built site in Chrome, the way GitHub Pages serves it. What breaks
// there (a path without /silkprint, a page older than the last deploy) works
// in the dev server and compiles without a word.
//
// Usage: GITHUB_PAGES=true pnpm build && pnpm test
// CHROME=/path/to/chrome picks a browser other than the installed Chrome.

import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { extname, join } from 'node:path';
import { after, before, beforeEach, test } from 'node:test';
import { chromium } from 'playwright-core';

const OUT = join(import.meta.dirname, '../out');
const TYPES = {
  '.css': 'text/css',
  '.html': 'text/html',
  '.js': 'text/javascript',
  '.mjs': 'text/javascript',
  '.mp4': 'video/mp4',
  '.png': 'image/png',
  '.svg': 'image/svg+xml',
  '.wasm': 'application/wasm',
  '.webp': 'image/webp',
};

const server = createServer(async (request, response) => {
  const { pathname } = new URL(request.url, 'http://localhost');
  if (pathname === '/silkprint') {
    response.writeHead(301, { location: '/silkprint/' }).end();
    return;
  }
  const file = pathname.replace(/^\/silkprint\//, '/').replace(/\/$/, '/index.html');
  try {
    assert.ok(pathname.startsWith('/silkprint/'));
    const body = await readFile(join(OUT, file));
    response.setHeader('content-type', TYPES[extname(file)] ?? 'application/octet-stream');
    // GitHub Pages answers ranges too, and a video can't skip ahead without them.
    const [, from, to] = /^bytes=(\d+)-(\d*)$/.exec(request.headers.range ?? '') ?? [];
    if (from === undefined) {
      response.end(body);
      return;
    }
    const last = to ? Number(to) : body.length - 1;
    response.writeHead(206, { 'content-range': `bytes ${from}-${last}/${body.length}` });
    response.end(body.subarray(Number(from), last + 1));
  } catch {
    response.writeHead(404).end();
  }
});

let browser;
let site;
let page;
let problems;

before(async () => {
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  site = `http://127.0.0.1:${server.address().port}/silkprint/`;
  browser = await chromium.launch(
    process.env.CHROME ? { executablePath: process.env.CHROME } : { channel: 'chrome' }
  );
});

after(async () => {
  await browser?.close();
  server.close();
});

beforeEach(async () => {
  page = await browser.newPage({ viewport: { width: 1280, height: 900 } });
  problems = [];
  page.on('pageerror', error => problems.push(String(error)));
  page.on('console', message => {
    if (message.type() === 'error') problems.push(message.text());
  });
  page.on('response', response => {
    if (response.status() >= 400) problems.push(`${response.status()} ${response.url()}`);
  });
});

/** The editor loads the engine when it is close, so this goes right to it. */
const openEditor = () => page.goto(`${site}#paper`);

/** The first page of the preview as a picture, once it is no longer `before`. */
async function shown(before = '') {
  const picture = await page.waitForFunction(
    previous => {
      const now = document.querySelector('#editor canvas')?.toDataURL();
      // A page that reloads before it got to the editor starts at the top.
      if (!now) document.querySelector('#editor')?.scrollIntoView();
      return now !== previous && now;
    },
    before,
    { timeout: 40_000 }
  );
  return picture.jsonValue();
}

test('every picture on the page loads', async () => {
  await page.goto(site);
  const pictures = page.locator('img');
  assert.ok((await pictures.count()) > 0);
  for (const picture of await pictures.all()) {
    await picture.scrollIntoViewIfNeeded();
    const width = await picture.evaluate(async image => {
      await image.decode().catch(() => {});
      return image.naturalWidth;
    });
    assert.ok(width > 0, await picture.getAttribute('src'));
  }
  assert.deepEqual(problems, []);
});

test('the film plays, and its chapters lead into it', async () => {
  await page.goto(site);
  const time = () => page.locator('video').evaluate(video => video.currentTime);
  await page.waitForFunction(() => document.querySelector('video').currentTime > 0.5);
  await page.getByRole('button', { name: /^paper/ }).click();
  assert.ok((await time()) > 40);
  await page.getByRole('button', { name: 'Pause the film' }).click();
  await page.getByRole('button', { name: 'Play the film' }).waitFor();
  assert.deepEqual(problems, []);
});

test('the install command can be copied', async () => {
  await page.context().grantPermissions(['clipboard-read', 'clipboard-write']);
  await page.goto(site);
  const command = page.locator('#install li').first();
  await command.getByRole('button').click();
  await command.getByText('copied').waitFor();
  const copied = await page.evaluate(() => navigator.clipboard.readText());
  assert.ok((await command.locator('code').innerText()).includes(copied));
  assert.match(copied, /silkprint/);
});

test('nothing sticks out of a phone', async () => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto(site);
  const wide = await page.evaluate(() =>
    [...document.querySelectorAll('main *, header *, footer *')]
      .filter(element => element.getBoundingClientRect().right > innerWidth + 1)
      .filter(element => !element.closest('pre, code, textarea, select'))
      .map(element => element.outerHTML.slice(0, 100))
  );
  assert.deepEqual(wide, []);
});

test('the preview follows the text and the theme', async () => {
  const fonts = [];
  page.on('request', request => {
    if (request.url().includes('/fonts/')) fonts.push(request.url());
  });
  await openEditor();
  const sample = await shown();
  assert.ok(!fonts.some(url => url.includes('Emoji')), 'the emoji font waits until it is needed');

  // The icon of an alert is an emoji that isn't in the text.
  await page.fill('#editor textarea', '# Hello\n\nSome $x^2$\n\n> [!TIP]\n> Try it.');
  const edited = await shown(sample);
  assert.ok(fonts.some(url => url.includes('Emoji')));

  await page.getByLabel('Theme', { exact: true }).selectOption('dracula');
  const dark = await shown(edited);
  await page.getByRole('button', { name: 'sakura' }).click();
  await shown(dark);
  assert.equal(await page.getByLabel('Theme', { exact: true }).inputValue(), 'sakura');

  const [download] = await Promise.all([
    page.waitForEvent('download'),
    page.getByText('Download PDF').click(),
  ]);
  const pdf = await readFile(await download.path());
  assert.equal(pdf.subarray(0, 5).toString(), '%PDF-');
  assert.deepEqual(problems, []);
});

test('a failed download can be tried again', async () => {
  await page.route('**/*.wasm*', route => route.abort(), { times: 1 });
  await openEditor();
  await page.getByText('Retry').click();
  await shown();
});

for (const [what, stale] of [
  ['its scripts', html => html.replace(/(chunks\/)[0-9a-f]{6}/g, '$1000000')],
  ['the code that draws the preview', null],
]) {
  test(`a page older than the last deploy finds ${what} gone and reloads`, async () => {
    if (stale) {
      await page.route(
        site,
        async route => {
          const response = await route.fetch();
          await route.fulfill({ response, body: stale(await response.text()) });
        },
        { times: 1 }
      );
    } else {
      // What isn't in the page itself is loaded later, by the scripts.
      const html = await readFile(join(OUT, 'index.html'), 'utf8');
      let gone = false;
      await page.route('**/chunks/*.js', route => {
        const late = !html.includes(route.request().url().split('/').pop());
        if (!late || gone) return route.continue();
        gone = true;
        return route.fulfill({ status: 404 });
      });
    }
    await openEditor();
    await shown();
  });
}
