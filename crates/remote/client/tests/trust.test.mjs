// SPDX-License-Identifier: AGPL-3.0-only
// Run with node --test and Playwright Chromium and ws available to Node.

import { test } from 'node:test';
import { createServer } from 'node:http';
import { once } from 'node:events';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import assert from 'node:assert/strict';

const require = createRequire(import.meta.url);
const { WebSocketServer } = require('ws');
const { chromium } = require(process.env.PLAYWRIGHT_MODULE ?? 'playwright');

const types = { html: 'text/html', js: 'text/javascript', css: 'text/css' };
const code = '4821';

/** A host that hands out `token-1`, `token-2`, … and keeps devices only when `keep` is set. */
async function host(keep) {
  const trusted = new Set();
  const seen = [];
  const state = { trusted, seen, peer: null, accept: true };
  let pairings = 0;
  const server = createServer((request, response) => {
    const name = request.url.split('?')[0].slice(1) || 'index.html';
    const type = types[name.split('.').pop()];
    if (!type) return response.writeHead(404).end();
    response.writeHead(200, { 'Content-Type': type });
    response.end(readFileSync(new URL(`../${name}`, import.meta.url)));
  });
  const sockets = new WebSocketServer({ server, path: '/ws' });
  sockets.on('connection', socket => socket.on('message', raw => {
    const message = JSON.parse(raw);
    if (message.t !== 'pair' && message.t !== 'hello') return;
    seen.push(message);
    const paired = message.t === 'pair' && message.code === code && state.accept;
    if (!paired && !(message.t === 'hello' && trusted.has(message.token))) {
      socket.send(JSON.stringify({ t: 'denied', why: message.t === 'pair' ? 'code' : 'forgotten' }));
      return socket.close();
    }
    const token = paired ? `token-${++pairings}` : undefined;
    if (paired) trusted.add(token);
    state.peer?.send(JSON.stringify({ t: 'denied', why: 'replaced' }));
    state.peer?.close();
    state.peer = socket;
    socket.on('close', () => { if (state.peer === socket) state.peer = null; });
    socket.send(JSON.stringify({
      t: 'welcome', v: 1, id: 'phone', name: 'Synthetic', host: 'Synthetic Host', conn: 1, via: 'wifi',
      ...(token && { token }), ...(keep && { keep: true }),
    }));
    socket.send(JSON.stringify({
      t: 'proj', g: 1, rev: 1, host: 'Synthetic Host', you: 5, access: 'play', follow: true, ready: true,
      tracks: [{ id: 5, name: 'Synthetic', kind: 'inst', color: '#416600' }], sections: [],
    }));
  }));
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  state.origin = `http://127.0.0.1:${server.address().port}`;
  state.close = () => {
    for (const socket of sockets.clients) socket.terminate();
    server.close();
  };
  return state;
}

async function visit(browser, run, keep = true) {
  const state = await host(keep);
  const context = await browser.newContext({ serviceWorkers: 'block' });
  context.setDefaultTimeout(5000);
  try {
    await run(state, context);
  } finally {
    await context.close();
    state.close();
  }
}

const connected = page => page.getByText('Connected · Wi-Fi', { exact: false }).waitFor();
const awaiting = page => page.getByText('Awaiting pairing', { exact: true }).waitFor();
const saved = page => page.evaluate(() => [
  localStorage.getItem('ndms-remote-pairing'), sessionStorage.getItem('ndms-remote-pairing'),
]);

async function open(state, context, path = '/') {
  const page = await context.newPage();
  await page.goto(state.origin + path);
  return page;
}

test('A phone the host remembers returns without a code until the host revokes it', { timeout: 60_000, concurrency: 4 }, async t => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE });
  try {
    await Promise.all([t.test('a closed tab, a phone Disconnect and a host Disconnect keep the pairing', () =>
      visit(browser, async (state, context) => {
        let page = await open(state, context, `/#p=${code}`);
        await connected(page);
        assert.deepEqual(await saved(page), ['token-1', null]);
        await page.close();

        page = await open(state, context);
        await connected(page);
        assert.deepEqual([state.seen.at(-1).t, state.seen.at(-1).token], ['hello', 'token-1']);

        await page.getByRole('button', { name: 'Disconnect', exact: true }).click();
        await page.getByText('Disconnected', { exact: true }).waitFor();
        await page.getByRole('button', { name: 'Reconnect', exact: true }).click();
        await connected(page);

        state.peer.send(JSON.stringify({ t: 'kicked' }));
        await page.getByText('Disconnected by the host', { exact: true }).waitFor();
        await page.getByRole('button', { name: 'Reconnect', exact: true }).click();
        await connected(page);
        assert.equal(state.seen.filter(message => message.t === 'pair').length, 1);

        state.trusted.clear();
        state.peer.close();
        await page.getByText('Access revoked.', { exact: false }).waitFor();
        assert.deepEqual(await saved(page), [null, null]);
        await page.reload();
        await awaiting(page);
      })), t.test('a second scan shows the earlier token and a failed one keeps it', () =>
      visit(browser, async (state, context) => {
        let page = await open(state, context, `/#p=${code}`);
        await connected(page);
        await page.close();
        page = await open(state, context, `/?again#p=${code}`);
        await connected(page);
        assert.deepEqual([state.seen.at(-1).t, state.seen.at(-1).token], ['pair', 'token-1']);
        assert.deepEqual(await saved(page), ['token-2', null]);
        await page.close();

        state.accept = false;
        page = await open(state, context, `/?expired#p=${code}`);
        await page.getByText('Pairing code expired', { exact: false }).waitFor();
        assert.deepEqual(await saved(page), ['token-2', null]);
        await page.getByRole('button', { name: 'Reconnect', exact: true }).click();
        await connected(page);
      })), t.test('two open tabs do not take the connection from each other in turns', () =>
      visit(browser, async (state, context) => {
        const first = await open(state, context, `/#p=${code}`);
        await connected(first);
        const second = await open(state, context);
        await connected(second);
        await first.getByText('Opened in another tab.', { exact: false }).waitFor();
        await second.waitForTimeout(1200);
        assert.equal(state.seen.length, 2);
        assert.equal(await second.locator('#status').getAttribute('data-state'), 'ready');
      })), t.test('a host that does not remember phones leaves nothing for the next tab', () =>
      visit(browser, async (state, context) => {
        const page = await open(state, context, `/#p=${code}`);
        await connected(page);
        assert.deepEqual(await saved(page), [null, 'token-1']);
        await awaiting(await open(state, context));
        await page.getByRole('button', { name: 'Disconnect', exact: true }).click();
        assert.deepEqual(await saved(page), [null, null]);
      }, false))]);
  } finally {
    await browser.close();
  }
});
