// SPDX-License-Identifier: AGPL-3.0-only
// Run with node --test and Playwright Chromium and ws available to Node.

import { test } from 'node:test';
import { createServer } from 'node:http';
import { once } from 'node:events';
import { readFileSync } from 'node:fs';
import { setTimeout as delay } from 'node:timers/promises';
import { createRequire } from 'node:module';
import assert from 'node:assert/strict';

const require = createRequire(import.meta.url);
const { WebSocketServer } = require('ws');
const { chromium } = require(process.env.PLAYWRIGHT_MODULE ?? 'playwright');

const assets = new Map([
  ['/', ['index.html', 'text/html']],
  ['/client.js', ['client.js', 'text/javascript']],
  ['/style.css', ['style.css', 'text/css']],
  ['/manifest.webmanifest', ['manifest.webmanifest', 'application/manifest+json']],
  ['/sw.js', ['sw.js', 'text/javascript']],
  ['/icon-192.png', ['icon-192.png', 'image/png']],
  ['/icon-512.png', ['icon-512.png', 'image/png']],
]);

async function until(condition, message) {
  const deadline = Date.now() + 3000;
  while (Date.now() < deadline) {
    if (condition()) return;
    await delay(15);
  }
  assert.fail(message);
}

test('remote gestures follow one connection and one project generation', { timeout: 60_000 }, async () => {
  const code = String(1000 + Math.floor(Math.random() * 9000));
  const token = crypto.randomUUID();
  const tracks = [{ id: 5, name: 'Test Synth', kind: 'inst', color: '#416600' }];
  const seen = [];
  const held = new Set();
  const errors = [];
  let generation = 7;
  let peer;
  let resumed = false;
  let rejectPair = false;

  const publish = (ws, t, extras = {}) => ws.send(JSON.stringify({ t, g: generation, ...extras }));
  const project = (ws, access = 'control') => publish(ws, 'proj', {
    host: 'Synthetic Host', tracks, you: 5, access, follow: true, ready: true,
  });

  const server = createServer((request, response) => {
    const url = new URL(request.url, origin);
    const asset = assets.get(url.pathname);
    if (!asset) {
      response.writeHead(404).end();
      return;
    }
    const [file, type] = asset;
    response.writeHead(200, {
      'Content-Type': type,
      'Referrer-Policy': 'no-referrer',
      'Content-Security-Policy': `default-src 'self'; script-src 'self'; style-src 'self'; connect-src 'self' ws://${url.host}; img-src 'self'; worker-src 'self'; object-src 'none'`,
    });
    response.end(readFileSync(new URL(`../${file}`, import.meta.url)));
  });
  const websocket = new WebSocketServer({ server, path: '/ws' });
  websocket.on('connection', ws => {
    ws.on('close', () => {
      if (peer === ws) {
        peer = null;
        held.clear();
      }
    });
    ws.on('message', raw => {
      const message = JSON.parse(raw);
      if (message.t === 'pair' || message.t === 'hello') {
        if (message.v !== 1 || (message.t === 'pair' && (message.code !== code || rejectPair)) ||
            (message.t === 'hello' && message.token !== token)) {
          publish(ws, 'denied', { why: message.t === 'pair' ? 'code' : 'forgotten' });
          ws.close();
          return;
        }
        peer = ws;
        resumed ||= message.t === 'hello';
        publish(ws, 'welcome', { host: 'Synthetic Host', conn: 1, via: 'wifi', token });
        project(ws);
        publish(ws, 'theme', { on: 'light', th: { light: { dark: false } } });
        publish(ws, 'tp', { bpm: 123, play: false });
        return;
      }
      if (message.t === 'ping') {
        for (const pitch of held) {
          if (!message.h.includes(pitch)) held.delete(pitch);
        }
        publish(ws, 'pong', { c: message.c });
        return;
      }
      seen.push(message);
      if (message.g !== generation) return;
      if (message.t === 'on') held.add(message.p);
      if (message.t === 'off') held.delete(message.p);
      if (message.t === 'sub' && message.s === 'Mixer') {
        publish(ws, 'mix', { ch: [[5, 0.75, 0.25, 0, 0, 0]], m: [1] });
      }
      if (message.t === 'sub' && message.s === 'Scenes') {
        publish(ws, 'ses', { n: 1, tr: [{ id: 5, c: [[1, 4, 0]] }] });
      }
      if (message.t === 'sub' && message.s === 'Macros') {
        publish(ws, 'mac', {
          id: 5, di: 0, pg: 0, devs: ['Synth'], pgs: ['Main'], k: [{ n: 'Tone', v: 0.4, txt: '40%' }],
        });
      }
    });
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const origin = `http://127.0.0.1:${server.address().port}`;
  let browser;
  try {
    browser = await chromium.launch({
      executablePath: process.env.CHROMIUM_EXECUTABLE,
      headless: true,
      timeout: 6000,
      args: ['--disable-background-networking', '--disable-component-update', '--disable-sync'],
    });
    const page = await browser.newPage({
      viewport: { width: 375, height: 812 }, hasTouch: true, isMobile: true, serviceWorkers: 'block',
    });
    page.setDefaultTimeout(2500);
    await page.route('**/*', route => new URL(route.request().url()).origin === origin
      ? route.continue() : route.abort());
    page.on('pageerror', error => errors.push(error.name));
    await page.goto(new URL(`#p=${code}`, origin).href);
    await page.getByText('Synthetic Host', { exact: true }).waitFor();
    await page.getByText('123.0 BPM').waitFor();
    assert.equal(new URL(page.url()).hash, '');

    const note = page.locator('[data-pitch]').first();
    const pointer = (target, type, pointerId) => target.dispatchEvent(type, {
      pointerId, pointerType: 'touch', button: 0, buttons: type === 'pointerdown' ? 1 : 0, bubbles: true,
    });
    await note.waitFor();
    assert.equal(await page.locator('html').getAttribute('data-theme'), 'light');
    assert.equal(await page.evaluate(() => document.body.scrollWidth <= innerWidth), true);
    assert.ok((await note.boundingBox()).height >= 44);
    const pitch = Number(await note.getAttribute('data-pitch'));
    const count = t => seen.filter(message => message.t === t && message.p === pitch).length;
    await pointer(note, 'pointerdown', 1);
    await pointer(note, 'pointerdown', 2);
    await until(() => held.has(pitch), 'note on reaches the host');
    await pointer(note, 'pointerup', 1);
    await pointer(note, 'pointercancel', 2);
    await until(() => count('off') === 1, 'only the final pointer releases the note');
    assert.equal(count('on'), 1);
    assert.equal(held.size, 0);

    await pointer(note, 'pointerdown', 3);
    await until(() => held.has(pitch), 'second note reaches the host');
    await page.evaluate(() => {
      Object.defineProperty(document, 'hidden', { configurable: true, value: true });
      document.dispatchEvent(new Event('visibilitychange'));
      delete document.hidden;
    });
    await until(() => count('off') === 2, 'hidden page releases its notes');
    assert.equal(held.size, 0);

    await note.focus();
    await page.keyboard.down('Space');
    await until(() => held.has(pitch), 'keyboard starts a note');
    await page.keyboard.up('Space');
    await until(() => count('off') === 3, 'keyboard releases the note');

    await page.getByRole('button', { name: 'Play', exact: true }).click();
    await until(() => seen.some(message => message.t === 'play' && message.g === 7), 'transport uses generation');

    await page.getByRole('button', { name: 'Mixer', exact: true }).click();
    const fader = page.locator('[data-kind="vol"]');
    await fader.waitFor();
    await pointer(fader, 'pointerdown', 4);
    await fader.evaluate(input => { input.value = '1.1'; input.dispatchEvent(new Event('input', { bubbles: true })); });
    await pointer(fader, 'pointerup', 4);
    await until(() => seen.filter(message => message.t === 'vol').length === 3, 'volume drag sends a single gesture');
    assert.deepEqual(seen.filter(message => message.t === 'vol').map(({ ph }) => ph), [1, 0, 2]);

    await page.getByRole('button', { name: 'Scenes', exact: true }).click();
    await page.getByRole('button', { name: 'Test Synth · Ready' }).click();
    await until(() => seen.some(({ t, id, i }) => t === 'launch' && id === 5 && i === 0), 'clip launch uses slot target');

    await page.getByRole('button', { name: 'Macros', exact: true }).click();
    await page.getByText('40%', { exact: true }).waitFor();
    const knob = page.locator('[data-macro="0"]');
    await pointer(knob, 'pointerdown', 5);
    await pointer(knob, 'pointerup', 5);
    await until(() => seen.some(({ t, ph, di, pg }) => t === 'mac' && ph === 2 && di === 0 && pg === 0), 'macro release includes device and page');

    await page.getByRole('button', { name: 'Pads', exact: true }).click();
    const pad = page.locator('[data-pitch]').first();
    await pad.tap();
    await until(() => seen.some(message => message.t === 'off' && message.p === 36), 'touch tap releases the pad');
    await pointer(pad, 'pointerdown', 6);
    await until(() => held.has(36), 'held pad before project rotation');
    held.clear();
    generation++;
    project(peer, 'play');
    publish(peer, 'tp', { g: generation - 1, bpm: 30 });
    await page.getByText('Project changed.', { exact: false }).waitFor();
    assert.equal(await page.getByRole('button', { name: 'Play', exact: true }).isEnabled(), false);
    assert.equal(await page.getByText('30.0 BPM').count(), 0);
    const before = seen.length;
    await pointer(pad, 'pointerup', 6);
    await pointer(pad, 'pointerdown', 7);
    await until(() => held.has(36), 'new project permits notes');
    assert.equal(seen.slice(before).some(message => message.t === 'off'), false);

    peer.close();
    await until(() => resumed, 'closed connection re-authenticates');
    assert.equal(held.size, 0);
    await page.getByRole('button', { name: 'Play', exact: true }).waitFor();
    publish(peer, 'denied', { why: 'forgotten' });
    peer.close();
    await page.getByText('Access revoked.', { exact: false }).waitFor();
    assert.equal(await page.getByRole('button', { name: 'Reconnect' }).count(), 0);

    rejectPair = true;
    await page.locator('#code').fill(code);
    await page.getByRole('button', { name: 'Connect', exact: true }).click();
    await page.getByText('Pairing code expired', { exact: false }).waitFor();
    assert.equal(await page.evaluate(() => document.querySelector('#code').value), '');
    assert.deepEqual(errors, []);
    assert.equal(await page.evaluate(() => document.body.scrollWidth <= innerWidth), true);
  } finally {
    for (const socket of websocket.clients) socket.terminate();
    websocket.close();
    server.close();
    await browser?.close();
  }
});
