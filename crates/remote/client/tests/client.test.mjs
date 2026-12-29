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
  ['/theme.js', ['theme.js', 'text/javascript']],
  ['/style.css', ['style.css', 'text/css']],
  ['/manifest.webmanifest', ['manifest.webmanifest', 'application/manifest+json']],
  ['/sw.js', ['sw.js', 'text/javascript']],
  ['/keepawake.mp4', ['keepawake.mp4', 'video/mp4']],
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
  const token = Buffer.from(crypto.getRandomValues(new Uint8Array(32))).toString('base64url');
  const tracks = [
    { id: 5, name: 'Test Synth', kind: 'inst', color: '#416600', mpe: true },
    { id: 8, name: 'Test Drums', kind: 'drum', color: '#952e1c', pads: [[48, 'Synthetic drum']] },
    { id: 12, name: 'Test Group', kind: 'group' },
  ];
  const scenes = { n: 1, tr: [
    { id: 5, c: [[1, 4, 0]] }, { id: 8, c: [[1, 4, 0]] }, { id: 12, c: [[1, 4, 0]] },
  ] };
  const queued = { ...scenes, q: [0], tr: [
    { id: 5, w: 0, c: [[1, 4, 0]] }, { id: 8, c: [[2, 4, 0]] },
  ] };
  const seen = [];
  const held = new Set();
  const errors = [];
  let generation = 7;
  let revision = 1;
  let holdTrackSnapshot = false;
  let peer;
  let resumed;
  let selected = 5;
  let following = true;
  let rejectPair = false;

  const publish = (ws, t, extras = {}) => ws.send(JSON.stringify({ t, g: generation, ...extras }));
  const project = (ws, access = 'control') => publish(ws, 'proj', {
    host: 'Synthetic Host', tracks, you: selected, access, follow: following, ready: true, rev: revision,
    sections: [['Start', 0], ['Verse', 8], ['Outro', 28]],
  });
  const macro = (ws, id, name, txt, pg = 0) => publish(ws, 'mac', {
    id, di: 0, pg, devs: ['Synth', 'Plate Reverb'], pgs: ['Main', 'Alternate'],
    k: [{ n: name, v: 0.4, txt }, ...['Gain', 'Release', 'Attack', 'Width', 'Drive', 'Mix', 'Level']
      .map((n, i) => ({ n, v: 0.5, txt: `${i + 1} dB` }))],
  });

  const xy = (ws, id, ok = true) => publish(ws, 'xy', {
    id, ok, auto: false,
    x: ok ? { n: 'Cutoff', d: 'Auto Filter', v: 0.35, txt: '440 Hz', map: null, tilt: null } : {},
    y: ok ? { n: 'Resonance', d: 'Auto Filter', v: 0.45, txt: '45%', map: null, tilt: null } : {},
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
        publish(ws, 'welcome', { host: 'Synthetic Host', conn: 1, via: 'wifi', token });
        if (message.t === 'hello') {
          resumed = { track: message.track, follow: message.follow, screen: message.screen, fc: message.fc };
          return;
        }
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
      if (message.t === 'track') {
        selected = message.id;
        following = false;
        if (!holdTrackSnapshot) project(ws);
      }
      if (message.t === 'follow') {
        following = message.on;
        project(ws);
      }
      if (message.t === 'sub' && message.s === 'Mixer') {
        publish(ws, 'mix', {
          ch: [[5, 0.75, 0.25, 0, 0, 0, 0.42, 0.66, '<Guest>', 2], [12, 1, 0, 1, 0, 0]],
          m: [1, 0.8, 0.7, 'Self', 1],
        });
      }
      if (message.t === 'sub' && message.s === 'Scenes') {
        publish(ws, 'ses', scenes);
      }
      if (message.t === 'sub' && message.s === 'Macros') {
        macro(ws, selected, 'Tone', '40%');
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
    const context = await browser.newContext({
      viewport: { width: 375, height: 812 }, hasTouch: true, isMobile: true, serviceWorkers: 'block',
    });
    await context.route('**/*', route => new URL(route.request().url()).origin === origin
      ? route.continue() : route.abort());
    const page = await context.newPage();
    page.setDefaultTimeout(2500);
    page.on('pageerror', error => errors.push(error.name));
    await page.goto(new URL(`#p=${code}`, origin).href);
    await page.getByText('Synthetic Host', { exact: true }).waitFor();
    await page.getByText('123.00 BPM').waitFor();
    assert.equal(new URL(page.url()).hash, '');

    const focus = page.locator('#controller-focus');
    const knobs = { on: true, ctl: 'Synthetic', mode: 'device', id: 8, tn: 'Drums', dev: 'Filter', pg: 1, pn: 3 };
    publish(peer, 'foc', knobs);
    await focus.getByText('Knobs: Drums · Filter · 2 / 3').waitFor();
    assert.equal(await focus.getAttribute('title'), 'Synthetic: Drums · Filter · 2 / 3');
    assert.equal(await page.locator('#tracks').inputValue(), '5');
    publish(peer, 'foc', { ...knobs, dev: null });
    await focus.getByText('Knobs: Drums · no device').waitFor();
    publish(peer, 'foc', { on: true, mode: 'send', send: 1, bank: [9, 16] });
    await focus.getByText('Knobs: Send B · tracks 9–16').waitFor();
    publish(peer, 'foc', { on: false });
    await focus.waitFor({ state: 'hidden' });

    const note = page.locator('[data-pitch]').first();
    const pointer = (target, type, pointerId) => target.dispatchEvent(type, {
      pointerId, pointerType: 'touch', button: 0, buttons: type === 'pointerdown' ? 1 : 0, bubbles: true,
    });
    const header = page.locator('h1');
    const video = page.locator('#keep-awake');
    const hidePage = () => page.evaluate(() => {
      Object.defineProperty(document, 'hidden', { configurable: true, value: true });
      document.dispatchEvent(new Event('visibilitychange'));
      delete document.hidden;
    });
    await page.evaluate(() => {
      window.locks = [];
      Object.defineProperty(navigator, 'wakeLock', {
        configurable: true,
        value: {
          async request(type) {
            const lock = new EventTarget();
            lock.type = type;
            lock.release = async () => {
              lock.released = true;
              lock.dispatchEvent(new Event('release'));
            };
            window.locks.push(lock);
            return lock;
          },
        },
      });
    });
    await header.tap();
    await header.tap();
    assert.deepEqual(await page.evaluate(() => window.locks.map(lock => lock.type)), ['screen']);
    assert.equal(await video.evaluate(v => v.paused), true);
    await page.evaluate(() => window.locks[0].release());
    await header.tap();
    await hidePage();
    assert.equal(await page.evaluate(() => window.locks[1].released), true);
    await page.evaluate(() => {
      const grant = navigator.wakeLock.request;
      navigator.wakeLock.request = type => new Promise(resolve => {
        window.lateLock = () => resolve(grant(type));
      });
    });
    await header.tap();
    await hidePage();
    await page.evaluate(() => window.lateLock());
    await page.waitForFunction(() => window.locks[2]?.released);
    assert.equal(await video.evaluate(v => v.paused), true);
    await page.evaluate(() => {
      navigator.wakeLock.request = () => Promise.reject(new DOMException('Denied', 'NotAllowedError'));
    });
    await header.tap();
    await page.waitForFunction(() => document.querySelector('video').currentTime > 0);
    assert.ok(await video.evaluate(v => !v.paused && v.muted && v.loop && v.playsInline));
    await hidePage();
    assert.equal(await video.evaluate(v => v.paused), true);
    await page.evaluate(() => Object.defineProperty(navigator, 'wakeLock', { value: undefined }));
    await header.tap();
    await page.waitForFunction(() => !document.querySelector('video').paused);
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
    await hidePage();
    await until(() => count('off') === 2, 'hidden page releases its notes');
    assert.equal(held.size, 0);

    await note.focus();
    await page.keyboard.down('Space');
    await until(() => held.has(pitch), 'keyboard starts a note');
    await page.keyboard.up('Space');
    await until(() => count('off') === 3, 'keyboard releases the note');

    await page.getByRole('button', { name: 'Play', exact: true }).click();
    await until(() => seen.some(message => message.t === 'play' && message.g === 7), 'transport uses generation');

    const more = page.locator('#tempo');
    await more.click();
    const action = t => page.locator(`[data-transport="${t}"]`);
    const sections = page.locator('#sections button');
    await sections.first().waitFor();
    assert.deepEqual(await sections.locator('small').allTextContents(), ['Bar 1', 'Bar 3', 'Bar 8']);
    assert.equal(await action('undo').isDisabled(), true);
    publish(peer, 'tp', { bpm: 123, pos: 10.5, play: false, met: true, loop: false, can: true });
    await page.getByText('3.3.3', { exact: true }).waitFor();
    assert.equal(await sections.nth(1).getAttribute('aria-current'), 'true');
    assert.equal(await action('met').getAttribute('aria-pressed'), 'true');
    for (const t of ['met','loop','undo']) await action(t).click();
    await until(() => seen.some(m => m.t === 'undo'), 'transport controls reach the host');
    assert.deepEqual(seen.filter(m => ['met','loop','undo'].includes(m.t)), [
      { t: 'met', on: false, g: 7 }, { t: 'loop', on: true, g: 7 }, { t: 'undo', g: 7 },
    ]);
    await page.locator('#tap-tempo').evaluate(button => {
      const now = performance.now.bind(performance);
      try {
        for (const ms of [100, 4100, 4600, 5100]) {
          performance.now = () => ms;
          button.click();
        }
      } finally { performance.now = now; }
    });
    await until(() => seen.some(m => m.t === 'bpm'), 'three recent taps set the tempo');
    assert.deepEqual(seen.filter(m => m.t === 'bpm'), [{ t:'bpm', v:120, g:7 }]);
    await sections.nth(1).tap();
    await until(() => seen.some(m => m.t === 'seek' && m.v === 8), 'section tap seeks once');
    await pointer(sections.nth(1), 'pointerdown', 91);
    await until(() => seen.some(m => m.t === 'loopRange'), 'hold loops to the next section');
    await pointer(sections.nth(1), 'pointerup', 91);
    publish(peer, 'tp', { pos:10.5, bpm:120, ls:8, le:28, loop:true });
    await page.locator('#sections [aria-pressed="true"]').waitFor();
    assert.deepEqual(await sections.locator('small').allTextContents(), ['Bar 1', 'Looping', 'Bar 8']);
    await sections.nth(1).press('Shift+Enter');
    await until(() => seen.some(m => m.t === 'loop' && !m.on), 'existing range is toggled off');
    publish(peer, 'tp', { pos:10.5, bpm:120, ls:8, le:28, loop:false });
    await sections.nth(1).getByText('Bar 3').waitFor();
    await sections.last().press('Shift+Enter');
    await until(() => seen.filter(m => m.t === 'loopRange').length === 2, 'last range has four bars');
    assert.deepEqual(seen.filter(m => m.t === 'loopRange'), [
      { t:'loopRange', v:8, v2:28, on:true, g:7 }, { t:'loopRange', v:28, v2:44, on:true, g:7 },
    ]);
    assert.equal(seen.filter(m => m.t === 'seek').length, 1);
    assert.equal(await page.evaluate(() => document.body.scrollWidth <= innerWidth), true);
    await more.click();

    await page.getByRole('button', { name: 'Mixer', exact: true }).click();
    const synth = page.locator('[data-mix="5"]');
    const fader = synth.locator('[data-kind="vol"]');
    await fader.waitFor();
    const peaks = () => page.locator('.mix-row meter').evaluateAll(items => items.map(m => m.value));
    assert.deepEqual(await peaks(), [0.8, 0.7, 0.42, 0.66, 0, 0]);
    assert.equal(await synth.getByRole('button', { name: 'Arm' }).count(), 1);
    assert.equal(await page.locator('[data-mix="12"] [data-kind="arm"]').count(), 0);
    assert.deepEqual(await page.locator('.held').allTextContents(), ['', '<Guest> has it', '']);
    assert.equal(await fader.isEnabled(), false);
    assert.equal(await page.locator('#master-volume').isEnabled(), true);
    await pointer(fader, 'pointerdown', 36);
    await pointer(fader, 'pointerup', 36);
    publish(peer, 'mix', {
      ch: [[5, 0.75, 0.25, 0, 0, 0, 0.1, 0.2, 'Self', 1], [12, 1, 0, 1, 0, 0]],
      m: [0.9, 0.2, 0.3, 'Peer', 2],
    });
    await page.getByText('Peer has it', { exact: true }).waitFor();
    assert.equal(await fader.isEnabled(), true);
    assert.equal(await page.locator('#master-volume').isEnabled(), false);
    assert.deepEqual(await peaks(), [0.2, 0.3, 0.1, 0.2, 0, 0]);
    assert.deepEqual(await page.locator('.held').allTextContents(), ['Peer has it', '', '']);
    await pointer(fader, 'pointerdown', 4);
    await fader.evaluate(input => { input.value = '1.1'; input.dispatchEvent(new Event('input', { bubbles: true })); });
    await pointer(fader, 'pointerup', 4);
    await until(() => seen.filter(message => message.t === 'vol').length === 3, 'volume drag sends a single gesture');
    assert.deepEqual(seen.filter(message => message.t === 'vol').map(({ ph }) => ph), [1, 0, 2]);

    await page.getByRole('button', { name: 'Scenes', exact: true }).click();
    const synthClip = page.locator('[data-slot="5"]');
    const drumClip = page.locator('[data-slot="8"]');
    const scene = page.getByRole('button', { name: 'Scene 1', exact: true });
    const stopSynth = page.getByRole('button', { name: 'Stop Test Synth' });
    const stopDrums = page.getByRole('button', { name: 'Stop Test Drums' });
    const sessionEdits = () => seen.filter(({ t }) =>
      ['launch', 'scene', 'cancel', 'cancelScene', 'stopSlot', 'stopAll'].includes(t));
    const expected = [];
    const expectEdits = async (...messages) => {
      expected.push(...messages.map(message => ({ ...message, g: generation })));
      await until(() => sessionEdits().length >= expected.length, 'Session edits reach the host');
      assert.deepEqual(sessionEdits(), expected);
    };

    await page.getByRole('button', { name: 'Test Synth · Ready' }).click();
    await expectEdits({ t: 'launch', id: 5, i: 0 });
    assert.equal(await page.getByRole('button', { name: 'Stop Test Group' }).count(), 0);
    assert.equal(await page.locator('[data-slot="12"]').count(), 0);

    const cdp = await page.context().newCDPSession(page);
    const point = async target => {
      const { x, y, width, height } = await target.boundingBox();
      return { x: x + width / 2, y: y + height / 2 };
    };
    await cdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [
      { ...await point(synthClip), id: 1 },
      { ...await point(drumClip), id: 2 },
    ] });
    await cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
    await expectEdits({ t: 'launch', id: 5, i: 0 }, { t: 'launch', id: 8, i: 0 });

    publish(peer, 'ses', queued);
    await page.getByRole('button', { name: 'Test Synth · Queued' }).waitFor();
    assert.equal(await drumClip.getAttribute('title'), 'Hold to cancel');
    await synthClip.tap();
    await scene.tap();
    await expectEdits({ t: 'launch', id: 5, i: 0 }, { t: 'scene', i: 0 });

    const touch = async (target, type, pointerId, dx = 0) => {
      const { x, y } = await point(target);
      await target.dispatchEvent(type, {
        pointerId, pointerType: 'touch', button: 0, clientX: x + dx, clientY: y, bubbles: true,
      });
    };
    await touch(synthClip, 'pointerdown', 21);
    await expectEdits({ t: 'cancel', id: 5, i: 0 });
    await touch(synthClip, 'pointerup', 21);
    await synthClip.dispatchEvent('click', { detail: 1 });
    await touch(scene, 'pointerdown', 22);
    await expectEdits({ t: 'cancelScene', i: 0 });
    await touch(scene, 'pointerup', 22);
    await scene.dispatchEvent('click', { detail: 1 });

    await touch(synthClip, 'pointerdown', 23);
    await touch(synthClip, 'pointermove', 23, 20);
    await touch(drumClip, 'pointerdown', 24);
    await touch(drumClip, 'pointercancel', 24);
    await delay(550);
    await touch(synthClip, 'pointerup', 23);
    await synthClip.dispatchEvent('click', { detail: 1 });

    await touch(synthClip, 'pointerdown', 25);
    project(peer, 'play');
    await page.getByText('Host permission changed to note playing only.').waitFor();
    assert.equal(await stopSynth.isEnabled(), false);
    project(peer);
    await stopSynth.click({ trial: true });
    await touch(synthClip, 'pointerup', 25);
    await synthClip.dispatchEvent('click', { detail: 1 });

    await touch(synthClip, 'pointerdown', 26);
    await page.getByRole('button', { name: 'Mixer', exact: true }).click();
    await page.getByRole('button', { name: 'Scenes', exact: true }).click();
    await page.getByRole('button', { name: 'Test Synth · Ready' }).waitFor();
    await touch(synthClip, 'pointerup', 26);
    await synthClip.dispatchEvent('click', { detail: 1 });

    publish(peer, 'ses', queued);
    await page.getByRole('button', { name: 'Test Synth · Queued' }).waitFor();
    await touch(synthClip, 'pointerdown', 27);
    generation++;
    project(peer);
    publish(peer, 'ses', { ...queued, g: generation - 1 });
    publish(peer, 'ses', scenes);
    await page.getByRole('button', { name: 'Test Synth · Ready' }).waitFor();
    await touch(synthClip, 'pointerup', 27);
    await synthClip.dispatchEvent('click', { detail: 1 });

    publish(peer, 'ses', queued);
    await page.getByRole('button', { name: 'Test Synth · Queued' }).waitFor();
    await touch(synthClip, 'pointerdown', 28);
    peer.close();
    await until(() => resumed, 'Session reconnects after a held clip');
    resumed = false;
    project(peer);
    publish(peer, 'ses', scenes);
    await page.getByRole('button', { name: 'Test Synth · Ready' }).waitFor();
    await touch(synthClip, 'pointerup', 28);
    await synthClip.dispatchEvent('click', { detail: 1 });

    await stopSynth.tap();
    await stopDrums.focus();
    await page.keyboard.press('Space');
    await page.getByRole('button', { name: 'Stop clips', exact: true }).tap();
    await expectEdits({ t: 'stopSlot', id: 5 }, { t: 'stopSlot', id: 8 }, { t: 'stopAll' });

    tracks[0].grp = tracks[1].grp = 12;
    revision++;
    project(peer);
    publish(peer, 'ses', { n: 1, ax: 'across', tr: [
      { id: 12, k: [5, 8], c: [] }, ...scenes.tr.slice(0, 2),
    ] });
    const fold = page.locator('[data-track-group="12"]');
    await page.locator('.scene-grid[data-axis="across"]').waitFor();
    assert.equal(await fold.getAttribute('aria-expanded'), 'false');
    assert.equal(await synthClip.count(), 0);
    await page.locator('[data-slot="12"]').tap();
    await page.getByRole('button', { name: 'Stop Test Group' }).tap();
    await expectEdits({ t: 'launch', id: 12, i: 0 }, { t: 'stopSlot', id: 12 });
    publish(peer, 'ses', { n: 1, ax: 'across', tr: [
      { id: 12, k: [5, 8], partial: true, c: [] }, ...scenes.tr.slice(0, 2),
    ] });
    await page.locator('[data-slot="12"]:disabled').waitFor();
    assert.equal(await page.getByRole('button', { name: 'Stop Test Group' }).count(), 0);
    await fold.tap();
    await synthClip.waitFor();
    const options = page.locator('#appearance-options summary');
    await options.tap();
    const gridPreference = page.getByLabel('Session grid', { exact: true });
    await gridPreference.selectOption('down');
    await page.locator('.scene-grid[data-axis="down"]').waitFor();
    await gridPreference.selectOption('nota');
    await page.locator('.scene-grid[data-axis="across"]').waitFor();
    await options.tap();
    await page.getByRole('button', { name: 'Mixer', exact: true }).tap();
    assert.equal(await fold.getAttribute('aria-expanded'), 'true');
    delete tracks[0].grp;
    delete tracks[1].grp;
    revision++;
    project(peer);

    await page.getByRole('button', { name: 'Keys', exact: true }).click();
    await page.getByRole('button', { name: 'Keyboard', exact: true }).click();
    const white = page.locator('.keys-white');
    assert.equal(await white.first().evaluate(key => getComputedStyle(key).fontSize), '10px');
    const keyTouch = async (type, index) => {
      const touchPoints = [];
      if (index !== undefined) {
        const { x, y, width, height } = await white.nth(index).boundingBox();
        touchPoints.push({ x: x + width / 2, y: y + height * .8, id: 3 });
      }
      await cdp.send('Input.dispatchTouchEvent', { type, touchPoints });
    };
    const pitchAt = async index => Number(await white.nth(index).getAttribute('data-pitch'));
    const firstPitch = await pitchAt(0);
    const secondPitch = await pitchAt(1);
    await keyTouch('touchStart', 0);
    await until(() => held.has(firstPitch), 'touch starts on a white key');
    await keyTouch('touchMove', 1);
    await until(() => !held.has(firstPitch) && held.has(secondPitch), 'sliding retriggers the next key');
    await keyTouch('touchEnd');
    await until(() => held.size === 0, 'sliding releases the final key');
    await page.getByRole('button', { name: 'Expressive', exact: true }).click();
    await keyTouch('touchStart', 0);
    await until(() => held.has(firstPitch), 'expressive key held');
    await keyTouch('touchMove', 1);
    await until(() => seen.some(m => m.t === 'x' && m.p === firstPitch && m.d === 0 && m.v > 0), 'slide bends the held note');
    assert.deepEqual([...held], [firstPitch]);
    await keyTouch('touchEnd');
    await until(() => held.size === 0, 'expressive key released');
    await page.getByRole('button', { name: 'Chords', exact: true }).click();
    const chord = page.locator('.keys-chord').first();
    assert.deepEqual(await chord.evaluate(key => [...key.children].map(label => getComputedStyle(label).fontSize)),
      ['12px', '20px']);
    const triad = (await chord.getAttribute('data-chord')).split(',').map(Number);
    assert.equal(triad.length, 3);
    await cdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ ...await point(chord), id: 4 }] });
    await until(() => triad.every(p => held.has(p)), 'one touch plays the chord');
    await cdp.send('Input.dispatchTouchEvent', { type: 'touchCancel', touchPoints: [] });
    await until(() => held.size === 0, 'touch cancellation releases the whole chord');

    await page.getByRole('button', { name: 'Macros', exact: true }).click();
    await page.getByText('40%', { exact: true }).waitFor();
    const knob = page.locator('[data-macro="0"]');
    const display = page.locator('.macro-display');
    const openFull = page.getByRole('button', { name: 'Full screen', exact: true });
    assert.ok(await display.isHidden());
    assert.ok(await openFull.isDisabled());
    const dots = Buffer.alloc(128 * 48 / 16, 0xf0);
    dots[0] = 0xff;
    const led = { id: 5, di: 0, pg: 0, w: 128, h: 48, bpp: 4, enc: 'rle4', seq: 1, f: dots.toString('base64') };
    const knobBeforeFrame = await knob.elementHandle();
    publish(peer, 'led', led);
    await display.waitFor();
    assert.ok(await display.evaluate(canvas => {
      const ctx = canvas.getContext('2d');
      const alpha = x => ctx.getImageData(x, 2, 1, 1).data[3];
      return canvas.width === 512 && canvas.height === 192 && alpha(2) > alpha(66);
    }));
    const full = page.getByRole('dialog');
    const device = page.getByLabel('Macro device');
    const macroPage = page.getByLabel('Macro page');
    const macroStep = name => page.getByRole('button', { name, exact: true });
    assert.ok(await macroStep('Previous track').isDisabled());
    assert.ok(await macroStep('Previous device').isDisabled());
    const beforeSteps = seen.length;
    await macroStep('Next track').click();
    await macroStep('Next device').click();
    await until(() => seen.slice(beforeSteps).filter(({ t }) => t === 'nav').length === 2, 'step through tracks and devices');
    assert.deepEqual(seen.slice(beforeSteps).filter(({ t }) => t === 'nav'),
      ['track', 'device'].map(s => ({ t: 'nav', s, i: 1, id: 5, di: 0, pg: 0, rev: revision, g: generation })));
    const knobBoxes = () => page.getByRole('slider').evaluateAll(inputs => inputs.map(input => {
      const { x, y, width, height } = input.getBoundingClientRect();
      return { x, y, width, height };
    }));
    const portrait = await knobBoxes();
    const portraitDisplayWidth = (await display.boundingBox()).width;
    assert.equal(portrait.length, 8);
    assert.equal(new Set(portrait.map(box => box.y)).size, 2);
    assert.ok(portrait.every(box => box.width >= 44 && box.height >= 44));
    assert.ok(await full.isHidden());
    const beforeRotate = seen.length;
    await knob.focus();
    await pointer(knob, 'pointerdown', 61);
    await until(() => seen.slice(beforeRotate).some(({ t, ph }) => t === 'mac' && ph === 1), 'macro gesture starts before rotation');
    await page.setViewportSize({ width: 812, height: 375 });
    const landscape = await knobBoxes();
    assert.equal(await page.locator('.macro-row label').first().evaluate(el => getComputedStyle(el).fontSize), '9.5px');
    assert.equal(new Set(landscape.map(box => box.y)).size, 1);
    assert.ok(landscape.every((box, i) => box.width >= 44 && box.height >= 44 && (!i || box.x > landscape[i - 1].x)));
    const displayBox = await display.boundingBox();
    const navBox = await device.boundingBox();
    assert.ok(displayBox.width > portraitDisplayWidth);
    assert.ok(displayBox.x + displayBox.width <= navBox.x);
    assert.ok(landscape.every(box => box.y + box.height <= 375));
    assert.equal(await device.inputValue(), '0');
    assert.equal(await macroPage.inputValue(), '0');
    assert.equal(await knob.inputValue(), '0.4');
    assert.ok(await knobBeforeFrame.evaluate(input => input === document.activeElement));
    assert.ok(await full.isHidden());
    await pointer(knob, 'pointerup', 61);
    await until(() => seen.slice(beforeRotate).some(({ t, ph }) => t === 'mac' && ph === 2), 'macro gesture releases after rotation');
    assert.deepEqual(seen.slice(beforeRotate).filter(({ t }) => ['mac', 'nav', 'sub'].includes(t))
      .map(({ t, ph, id, di, pg }) => [t, ph, id, di, pg]), [['mac', 1, 5, 0, 0], ['mac', 2, 5, 0, 0]]);

    await page.setViewportSize({ width: 460, height: 320 });
    await page.getByRole('slider', { name: 'Level', exact: true }).scrollIntoViewIfNeeded();
    assert.ok((await knobBoxes()).every(box => box.width >= 44 && box.height >= 44));
    assert.ok(await page.evaluate(() => document.body.scrollWidth <= innerWidth));

    await page.locator('dialog').evaluate(dialog => {
      dialog.showModal = () => { throw new DOMException('Unavailable', 'InvalidStateError'); };
    });
    await openFull.click();
    await page.getByText('The device display could not open full screen.').waitFor();
    assert.ok(await display.isVisible());
    assert.ok(await full.isHidden());
    await page.locator('dialog').evaluate(dialog => { delete dialog.showModal; });
    await openFull.click();
    await full.waitFor();
    assert.equal(await full.evaluate(dialog => {
      const rect = dialog.getBoundingClientRect();
      return rect.x === 0 && rect.y === 0 && rect.width === innerWidth && rect.height === innerHeight;
    }), true);
    const fullDisplay = full.getByRole('img', { name: 'Device display' });
    const firstDotAlpha = (canvas, x) => canvas.evaluate((element, dotX) =>
      element.getContext('2d').getImageData(dotX, 2, 1, 1).data[3], x);
    assert.equal(await firstDotAlpha(fullDisplay, 2), await firstDotAlpha(display, 2));
    await page.setViewportSize({ width: 375, height: 812 });
    assert.ok(await full.isVisible());
    assert.equal(await full.getByRole('button', { name: 'Previous page' }).isDisabled(), true);
    await full.getByRole('button', { name: 'Next page' }).click();
    await until(() => seen.some(({ t, s, i }) => t === 'nav' && s === 'page' && i === 1), 'fullscreen advances the current device page');
    macro(peer, 5, 'Tone', '40%', 1);
    await full.getByText('Synth · Alternate', { exact: true }).waitFor();
    await full.getByText('Waiting for the device display…').waitFor();
    assert.ok(await fullDisplay.isHidden());
    const alternateDots = Buffer.alloc(128 * 48 / 16, 0xf0);
    alternateDots[1] = 0xff;
    publish(peer, 'led', { ...led, pg: 1, seq: 2, f: alternateDots.toString('base64') });
    await fullDisplay.waitFor();
    assert.ok(await firstDotAlpha(fullDisplay, 66) > await firstDotAlpha(fullDisplay, 2));
    assert.equal(await full.getByRole('button', { name: 'Next page' }).isDisabled(), true);
    await full.getByRole('button', { name: 'Close', exact: true }).click();
    await full.waitFor({ state: 'hidden' });
    assert.equal(await macroPage.inputValue(), '1');
    await page.locator('[aria-controls="macro-fullscreen"]:focus').waitFor();
    await openFull.click();
    await full.waitFor();
    await page.keyboard.press('Escape');
    await full.waitFor({ state: 'hidden' });
    macro(peer, 5, 'Tone', '40%');
    publish(peer, 'led', { ...led, seq: 3 });
    await page.waitForFunction(() => document.querySelector('[aria-label="Macro page"]')?.value === '0');
    await display.waitFor();
    const currentKnob = await knob.elementHandle();

    publish(peer, 'led', { ...led, id: 8, seq: 4, f: 'AA==' });
    publish(peer, 'tp', { bpm: 123 });
    await page.getByText('123.00 BPM').waitFor();
    assert.ok(await display.isVisible());
    publish(peer, 'led', { ...led, seq: 5, f: 'AA==' });
    await display.waitFor({ state: 'hidden' });
    assert.ok(await currentKnob.evaluate(input => input.isConnected));
    const beforeRelease = seen.length;
    await pointer(knob, 'pointerdown', 5);
    await pointer(knob, 'pointerup', 5);
    await until(() => seen.slice(beforeRelease).some(({ t, ph, di, pg }) => t === 'mac' && ph === 2 && di === 0 && pg === 0), 'macro release includes device and page');

    await knob.scrollIntoViewIfNeeded();
    const start = await point(knob);
    const beforeDrag = seen.length;
    await cdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ ...start, id: 5 }] });
    await cdp.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [{ ...start, y: start.y - 60, id: 5 }] });
    await cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
    const moves = () => seen.slice(beforeDrag).filter(({ t }) => t === 'mac');
    await until(() => moves().some(({ ph }) => ph === 2), 'a vertical swipe finishes one macro gesture');
    assert.deepEqual(moves().map(({ ph, v }) => [ph, v]), [[1, 0.4], [0, 0.7], [2, 0.7]]);
    assert.equal(await knob.inputValue(), '0.7');
    await knob.press('ArrowUp');
    await until(() => moves().length >= 5, 'the dial remains keyboard accessible');
    assert.deepEqual(moves().slice(3).map(({ ph, v }) => [ph, v]), [[1, 0.71], [2, 0.71]]);

    const staleKnob = await knob.elementHandle();
    const staleDevice = await page.getByLabel('Macro device').elementHandle();
    selected = 8;
    project(peer);
    macro(peer, 5, 'Late Tone', '99%');
    await page.getByText('No macro controls on this track.').waitFor();
    assert.equal(await page.locator('#tracks').inputValue(), '8');
    assert.equal(await page.locator('#follow').isChecked(), true);
    const edits = () => seen.filter(message => ['mac', 'nav'].includes(message.t)).length;
    const beforeStale = edits();
    await staleKnob.evaluate(input => input.dispatchEvent(new Event('input')));
    await staleDevice.evaluate(select => select.dispatchEvent(new Event('change')));
    macro(peer, 8, 'Drum Tone', '55%');
    macro(peer, 5, 'Late Tone', '99%');
    publish(peer, 'tp', { bpm: 125 });
    await page.getByText('125.00 BPM').waitFor();
    await page.locator('#follow').uncheck();
    await until(() => !following, 'host received the follow change after the stale events');
    assert.equal(edits(), beforeStale);
    assert.equal(await page.getByText('55%').count(), 1);
    assert.equal(await page.getByText('99%').count(), 0);

    await page.getByRole('button', { name: 'XY', exact: true }).tap();
    await until(() => seen.some(message => message.t === 'sub' && message.s === 'XY'), 'XY subscribes');
    await page.getByText('Waiting for XY controls…').waitFor();
    xy(peer, 5);
    xy(peer, 8, false);
    await page.getByText('This track has no Auto Filter or Nota Flux XY controls.').waitFor();
    assert.equal(await page.getByRole('button', { name: 'Hold', exact: true }).isDisabled(), true);
    xy(peer, 8);
    await page.getByText('440 Hz', { exact: true }).waitFor();

    const padXy = page.getByRole('img', { name: 'XY pad' });
    const cutoff = page.getByRole('slider', { name: 'X · Cutoff' });
    const resonance = page.getByRole('slider', { name: 'Y · Resonance' });
    const xyMessages = () => seen.filter(({ t }) => t === 'xy');
    const touchXy = async (type, pointerId, x, y) => {
      await padXy.scrollIntoViewIfNeeded();
      const box = await padXy.boundingBox();
      await padXy.dispatchEvent(type, {
        pointerId, pointerType: 'touch', button: 0, bubbles: true,
        clientX: box.x + box.width * x, clientY: box.y + box.height * (1 - y),
      });
    };
    const closeTo = (actual, expected) => assert.ok(Math.abs(actual - expected) < .005);
    const assertXy = (message, phase, x, y, axis = 0) => {
      assert.equal(message.ph, phase);
      assert.equal(message.i, axis);
      assert.equal(message.s, 'xy');
      assert.equal(message.g, generation);
      closeTo(message.v, x);
      closeTo(message.v2, y);
    };

    await cutoff.press('ArrowRight');
    await until(() => xyMessages().length === 2, 'keyboard step sends one complete X transaction');
    xyMessages().forEach((message, i) => assertXy(message, i === 0 ? 1 : 2, .36, .45, 1));
    await resonance.press('End');
    await until(() => xyMessages().length === 4, 'keyboard End reaches maximum in Y');
    assertXy(xyMessages().at(-1), 2, .36, 1, 2);

    await touchXy('pointerdown', 70, .25, .30);
    await until(() => xyMessages().length === 5, 'touch begins the two-axis transaction');
    await delay(30);
    await touchXy('pointermove', 70, .75, .80);
    await until(() => xyMessages().length === 6, 'moving the captured touch updates the preview');
    await touchXy('pointerdown', 71, 1, 0);
    await touchXy('pointercancel', 71, 1, 0);
    assert.equal(await cutoff.getAttribute('aria-valuetext'), '75%');
    await touchXy('pointercancel', 70, 0, 0);
    await touchXy('pointerup', 70, 0, 0);
    await until(() => xyMessages().length === 7, 'cancel ends the active touch only once');
    assertXy(xyMessages().at(-2), 0, .75, .80);
    assertXy(xyMessages().at(-1), 2, .75, .80);

    xy(peer, 8);
    await page.getByText('440 Hz', { exact: true }).waitFor();
    await page.getByRole('button', { name: 'Return', exact: true }).tap();
    await touchXy('pointerdown', 72, .90, .15);
    assert.equal(await resonance.getAttribute('aria-valuetext'), '15%');
    await touchXy('pointerup', 72, .90, .15);
    // Nota XY.svelte 75-93 takes the parameter home in steps before it ends the gesture.
    await until(() => xyMessages().at(-1).ph === 2, 'Return ends the gesture at its starting point');
    const glide = xyMessages().slice(8, -1);
    assert.ok(glide.length > 0 && glide.every(({ ph }) => ph === 0));
    assertXy(xyMessages().at(-1), 2, .35, .45);
    for (const step of glide) seen.splice(seen.indexOf(step), 1);
    await page.getByText('440 Hz', { exact: true }).waitFor();
    await page.getByRole('button', { name: 'Hold', exact: true }).tap();

    await touchXy('pointerdown', 73, .7, .8);
    await page.setViewportSize({ width: 812, height: 375 });
    await until(() => xyMessages().length === 11, 'rotation finalizes the held position');
    assertXy(xyMessages().at(-1), 2, .7, .8);
    await touchXy('pointermove', 73, .2, .2);
    await touchXy('pointerup', 73, .2, .2);
    assert.equal(await page.evaluate(() => document.body.scrollWidth <= innerWidth), true);
    await page.setViewportSize({ width: 375, height: 812 });
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));

    await touchXy('pointerdown', 74, .6, .8);
    await until(() => xyMessages().length === 12, 'held touch before changing track');
    holdTrackSnapshot = true;
    await page.locator('#tracks').selectOption('5');
    await until(() => selected === 5, 'host received track selection');
    await page.getByText('Waiting for XY controls…').waitFor();
    xy(peer, 8);
    await touchXy('pointerup', 74, .6, .8);
    await touchXy('pointerdown', 75, 1, 1);
    await touchXy('pointerup', 75, 1, 1);
    assert.equal(await cutoff.count(), 0);
    holdTrackSnapshot = false;
    project(peer);
    xy(peer, 8);
    xy(peer, 5);
    await cutoff.waitFor();
    assert.equal(xyMessages().length, 12);

    await touchXy('pointerdown', 76, .25, .70);
    await until(() => xyMessages().length === 13, 'held touch before the host edits the project');
    revision++;
    project(peer);
    await page.getByText('Waiting for XY controls…').waitFor();
    await touchXy('pointercancel', 76, .25, .70);
    xy(peer, 5);
    await page.getByText('440 Hz', { exact: true }).waitFor();
    assert.equal(xyMessages().length, 13);

    await touchXy('pointerdown', 77, .25, .70);
    await until(() => xyMessages().length === 14, 'held touch before socket disconnect');
    peer.close();
    await until(() => resumed, 'XY reconnects with a held touch');
    assert.deepEqual(resumed, { track: 5, follow: false, screen: 'XY', fc: true });
    resumed = null;
    xy(peer, 5);
    project(peer, 'play');
    await page.getByText('Waiting for XY controls…').waitFor();
    xy(peer, 5);
    await page.getByText('The host allows this device to play notes only.').waitFor();
    assert.equal(await cutoff.isDisabled(), true);
    await touchXy('pointerup', 77, .25, .70);
    await touchXy('pointerdown', 78, 1, 1);
    await touchXy('pointerup', 78, 1, 1);
    assert.equal(xyMessages().length, 14);
    const previousGeneration = generation;
    generation++;
    project(peer);
    publish(peer, 'xy', {
      g: previousGeneration, id: selected, ok: true,
      x: { n: 'Stale X', v: 1 }, y: { n: 'Stale Y', v: 1 },
    });
    await page.getByText('Waiting for XY controls…').waitFor();
    assert.equal(await page.getByRole('slider', { name: 'X · Stale X' }).count(), 0);
    xy(peer, 5);
    await cutoff.waitFor();
    const bounds = await padXy.boundingBox();
    await padXy.tap({ position: { x: bounds.width * .5, y: bounds.height * .5 } });
    await until(() => xyMessages().length === 16, 'browser touch captures and releases the XY pointer');
    assertXy(xyMessages().at(-2), 1, .5, .5);
    assertXy(xyMessages().at(-1), 2, .5, .5);

    const readTheme = () => page.evaluate(() => {
      const root = document.documentElement;
      const style = getComputedStyle(root);
      return {
        scheme: root.dataset.theme,
        background: style.getPropertyValue('--background').trim(),
        accent: style.getPropertyValue('--accent').trim(),
        ink: style.getPropertyValue('--accent-ink').trim(),
        surfaceRadius: getComputedStyle(document.querySelector('#surface')).borderRadius,
        buttonRadius: getComputedStyle(document.querySelector('#tabs button')).borderRadius,
        font: style.fontFamily,
      };
    });
    publish(peer, 'theme', {
      on: 'studio', dark: 'studio', light: 'day', ink: ['#141619', '#EDEFF1'], th: {
        day: { dark: false, c: { BgApp: '#f7f9f0', Accent: '#416600' } },
        studio: {
          dark: true, font: 'Courier New', name: 'Synthetic private name',
          r: { card: 8, field: 4, unknown: 12 },
          c: { BgApp: '#141619', Panel: '#1F2226', TextPrimary: '#EDEFF1', Accent: '#FFB775',
            AccentSoft: '#473122', Record: '#FC9087', Mute: '#A7AFB8', Solo: '#99CAF3' },
        },
      },
    });
    publish(peer, 'tp', { bpm: 126, play: true, rec: true });
    await page.getByText('126.00 BPM').waitFor();
    const { font, ...studio } = await readTheme();
    assert.deepEqual(studio, {
      scheme: 'dark', background: '#141619', accent: '#FFB775', ink: '#141619',
      surfaceRadius: '8px', buttonRadius: '4px',
    });
    assert.ok(font.startsWith('"Courier New", Geist'));
    const colors = selector => page.locator(selector).evaluate(el => {
      const style = getComputedStyle(el);
      return [style.backgroundColor, style.color];
    });
    assert.deepEqual(await colors('[data-transport="play"]'), ['rgb(255, 183, 117)', 'rgb(20, 22, 25)']);
    assert.deepEqual(await colors('[data-transport="rec"]'), ['rgb(252, 144, 135)', 'rgb(20, 22, 25)']);
    assert.deepEqual(await colors('#tabs [data-screen="XY"]'), ['rgb(71, 49, 34)', 'rgb(237, 239, 241)']);
    const xyValue = page.locator('.xy-value').first();
    assert.equal(await xyValue.evaluate(el => getComputedStyle(el).backgroundColor), 'rgb(65, 102, 0)');
    assert.equal(await xyValue.evaluate(el => getComputedStyle(el).color), 'rgb(237, 239, 241)');
    await page.locator('#appearance-options summary').click();
    const themePreference = page.getByLabel('Theme', { exact: true });
    await page.emulateMedia({ colorScheme: 'light' });
    await themePreference.selectOption('phone');
    assert.equal((await readTheme()).background, '#f7f9f0');
    await page.emulateMedia({ colorScheme: 'dark' });
    await page.waitForFunction(() => document.documentElement.dataset.theme === 'dark');
    assert.equal((await readTheme()).background, '#141619');
    const returning = await context.newPage();
    await returning.emulateMedia({ colorScheme: 'light' });
    await returning.goto(origin);
    await returning.getByText('Awaiting pairing', { exact: true }).waitFor();
    assert.equal(await returning.locator('#theme-mode').inputValue(), 'phone');
    assert.equal(await returning.locator('meta[name="theme-color"]').getAttribute('content'), '#f7f9f0');
    await returning.close();
    await themePreference.selectOption('host');
    await page.locator('#appearance-options summary').click();

    publish(peer, 'theme', {
      on: 'classic', ink: ['#141619', '#EDEFF1'], th: {
        classic: {
          dark: true, font: 'url(https://invalid.example)', r: { card: 1, field: 1 },
          c: { BgApp: '#0B0A09', Panel: '#141310', TextPrimary: '#E9E4D8', Accent: '#D8A03D' },
        },
      },
    });
    publish(peer, 'tp', { bpm: 128 });
    await page.getByText('128.00 BPM').waitFor();
    const classic = await readTheme();
    assert.equal(classic.background, '#0B0A09');
    assert.equal(classic.accent, '#D8A03D');
    assert.equal(classic.surfaceRadius, '1px');
    assert.equal(classic.buttonRadius, '1px');
    assert.ok(classic.font.startsWith('Geist'));
    assert.equal(classic.font.includes('invalid.example'), false);

    publish(peer, 'theme', {
      on: 'bad', th: { bad: {
        dark: true, r: { card: 90, field: 'url(https://invalid.example)' },
        c: { BgApp: '#12190f', Panel: 'url(https://invalid.example)', Accent: '#12190f' },
      } },
    });
    publish(peer, 'tp', { bpm: 127 });
    await page.getByText('127.00 BPM').waitFor();
    assert.deepEqual(await readTheme(), classic);

    const ccTab = page.getByRole('button', { name: 'CC', exact: true });
    const addSlider = page.getByRole('button', { name: '+ Add slider', exact: true });
    const sustain = page.getByRole('slider', { name: 'Sustain', exact: true });
    const modulation = page.getByRole('slider', { name: 'Modulation', exact: true });
    const ccMessages = () => seen.filter(({ t }) => t === 'cc');
    const cc = (value, id = 5) => ({ t: 'cc', id, channel: 16, cc: 64, value, g: generation });
    await ccTab.click();
    await until(() => seen.some(({ t, s }) => t === 'sub' && s === 'CC'), 'CC subscribes');
    assert.equal(await modulation.inputValue(), '0');
    assert.equal(await page.getByRole('slider', { name: 'Expression', exact: true }).inputValue(), '127');
    await addSlider.click();
    const controllers = page.getByLabel('Controller');
    const allowed = await controllers.locator('option').evaluateAll(options => options.map(option => Number(option.value)));
    assert.equal(allowed.length, 112);
    assert.ok([0, 64, 66, 69, 119].every(value => allowed.includes(value)));
    assert.ok([6, 38, 96, 97, 98, 99, 100, 101, 120].every(value => !allowed.includes(value)));
    await page.getByLabel('Name', { exact: true }).fill(' Sustain ');
    await controllers.selectOption('64');
    await page.getByLabel('Channel').selectOption('16');
    await page.getByRole('button', { name: 'Save', exact: true }).click();
    await sustain.waitFor();
    assert.equal(await page.getByLabel('Edit Sustain').innerText(), 'Sustain\nCC 64 · Ch 16');

    await pointer(sustain, 'pointerdown', 90);
    await sustain.fill('127');
    await until(() => ccMessages().length === 1, 'CC reaches the subscribed track');
    await modulation.dispatchEvent('pointerdown', {
      pointerId: 91, pointerType: 'touch', button: 0, bubbles: true, cancelable: true,
    });
    await modulation.fill('50');
    assert.equal(await modulation.inputValue(), '0');
    await pointer(modulation, 'pointercancel', 91);
    assert.equal(await sustain.inputValue(), '127');
    await pointer(sustain, 'pointercancel', 90);
    await pointer(sustain, 'pointerup', 90);
    await until(() => ccMessages().length === 2, 'cancelling the active touch releases the pedal');
    assert.deepEqual(ccMessages(), [cc(127), cc(0)]);
    assert.equal(await sustain.inputValue(), '0');

    await sustain.press('End');
    await until(() => ccMessages().length === 3, 'keyboard can set the pedal');
    await page.evaluate(() => {
      const prior = Object.getOwnPropertyDescriptor(document, 'hidden');
      Object.defineProperty(document, 'hidden', { configurable: true, value: true });
      document.dispatchEvent(new Event('visibilitychange'));
      if (prior) Object.defineProperty(document, 'hidden', prior);
      else delete document.hidden;
    });
    await until(() => ccMessages().length === 4, 'hiding releases the pedal');
    assert.deepEqual(ccMessages().slice(2), [cc(127), cc(0)]);

    await sustain.press('End');
    await page.getByRole('button', { name: 'Articulations', exact: true }).click();
    await page.getByText('Waiting for articulation maps…').waitFor();
    await until(() => ccMessages().length === 6, 'switching MIDI modes releases the pedal');
    assert.deepEqual(ccMessages().slice(4), [cc(127), cc(0)]);
    const loaded = [
      { id: 5, track: 'Test Synth', name: 'Test Strings' },
      { id: 8, track: 'Test Drums', name: '' },
    ];
    const art = (extra = {}) => publish(peer, 'art', {
      id: 5, maps: loaded, count: 2, current: -1, revision: 'selection-1', items: [
        { id: 17, name: 'Legato', color: '#123456', default: true },
        { id: 18, name: 'Staccato', color: '#ABCDEF', default: false },
      ], ...extra,
    });
    const legato = page.getByRole('button', { name: 'Legato Default', exact: true });
    const clearArt = page.getByRole('button', { name: 'Clear assignment', exact: true });
    const artCommands = () => seen.filter(({ t }) => t === 'art');
    art({ count: 0 });
    await legato.waitFor();
    assert.equal(await legato.isDisabled(), true);
    art({ revision: '' });
    await page.getByText('2 notes selected · Mixed').waitFor();
    assert.equal(await legato.isDisabled(), true);
    art();
    art();
    await legato.click();
    await until(() => artCommands().length === 1, 'articulation submits the precise selected-note revision');
    assert.deepEqual(artCommands(), [{ t: 'art', id: 5, i: 17, s: 'selection-1', g: generation }]);
    assert.equal(await legato.getAttribute('aria-pressed'), 'false');
    art({ current: 17, revision: 'selection-2' });
    await page.locator('.art-choices button[aria-pressed="true"]').waitFor();
    assert.equal(await legato.getAttribute('aria-pressed'), 'true');
    await clearArt.click();
    await until(() => artCommands().length === 2, 'clear uses the latest host revision');
    assert.deepEqual(artCommands().at(-1), { t: 'art', id: 5, i: 0, s: 'selection-2', g: generation });
    assert.equal(await legato.getAttribute('aria-pressed'), 'true');
    art({ current: 0 });
    await page.locator('.art-choices button:disabled').waitFor();
    assert.equal(await clearArt.isDisabled(), true);

    const staleLegato = await legato.elementHandle();
    holdTrackSnapshot = true;
    await page.getByLabel('Track and articulation map').selectOption('8');
    await until(() => selected === 8, 'choosing a map changes the selected track');
    art();
    await page.getByText('Waiting for articulation maps…').waitFor();
    await staleLegato.evaluate(control => control.click());
    holdTrackSnapshot = false;
    project(peer);
    art();
    art({ id: 8, count: 1, items: [{ id: 21, name: 'Brush', color: '#12345678' }] });
    await page.getByRole('button', { name: 'Brush', exact: true }).waitFor();
    assert.equal(await legato.count(), 0);
    assert.equal(artCommands().length, 2);

    revision++;
    project(peer);
    await page.getByText('Waiting for articulation maps…').waitFor();
    assert.equal(await page.getByRole('button', { name: 'Brush', exact: true }).count(), 0);
    project(peer, 'play');
    art({ id: 8 });
    await page.getByText('Enable full control in NDMS to send MIDI CC.').waitFor();
    assert.equal(await sustain.count(), 0);
    assert.equal(await clearArt.count(), 0);
    project(peer);
    art({ id: 8, g: generation - 1 });
    await page.getByText('Waiting for articulation maps…').waitFor();
    assert.equal(artCommands().length, 2);
    await page.getByRole('button', { name: 'CC sliders', exact: true }).click();
    await sustain.press('End');
    await until(() => ccMessages().length === 7, 'CC uses the newly confirmed current track');
    const trackChange = seen.length;
    await page.locator('#tracks').selectOption('5');
    await until(() => selected === 5 && !following, 'choosing a track stops following the host');
    assert.deepEqual(seen.slice(trackChange, trackChange + 2), [cc(0, 8), { t: 'track', id: 5, g: generation }]);
    assert.deepEqual(ccMessages().slice(6), [cc(127, 8), cc(0, 8)]);
    await page.locator('#tracks:enabled').waitFor();
    await sustain.press('End');
    await until(() => ccMessages().length === 9, 'pedal held before host changes track');
    const hostChange = seen.length;
    selected = 8;
    project(peer);
    await page.waitForFunction(() => document.querySelector('#tracks').value === '8');
    assert.equal(await sustain.inputValue(), '0');
    await sustain.press('End');
    await until(() => ccMessages().length === 10, 'another pedal can be sent after a host-driven change');
    assert.deepEqual(seen.slice(hostChange), [cc(127, 8)]);
    selected = 5;
    project(peer);
    await page.waitForFunction(() => document.querySelector('#tracks').value === '5');
    await sustain.press('End');
    await until(() => ccMessages().length === 11, 'pedal held before leaving the screen');
    await page.getByRole('button', { name: 'Pads', exact: true }).click();
    await until(() => ccMessages().length === 12, 'leaving CC releases the pedal');
    assert.deepEqual(ccMessages().slice(8), [cc(127), cc(127, 8), cc(127), cc(0)]);
    const pad = page.locator('.note[data-pitch="36"]');
    const banks = page.getByRole('group', { name: 'Bank', exact: true });
    const grid = page.locator('.note');
    const pitches = () => grid.evaluateAll(pads => pads.map(p => Number(p.dataset.pitch)));
    const checkLayout = async (columns, rows) => {
      const layout = await grid.evaluateAll(pads => {
        window.scrollTo(0, 0);
        const nav = document.querySelector('#tabs').getBoundingClientRect();
        const surface = document.querySelector('#surface').getBoundingClientRect();
        const boxes = pads.map(p => p.getBoundingClientRect());
        return {
          columns: new Set(boxes.map(box => box.x)).size,
          rows: new Set(boxes.map(box => box.y)).size,
          rail: nav.right <= surface.left,
          visible: document.body.scrollWidth <= innerWidth && boxes.every(box =>
            box.top >= 0 && box.bottom <= innerHeight + 1 && box.height >= 44),
        };
      });
      assert.deepEqual(layout, { columns, rows, rail: columns === 8, visible: true });
    };
    await checkLayout(4, 4);
    assert.deepEqual(await pitches(), [48,49,50,51,44,45,46,47,40,41,42,43,36,37,38,39]);
    await grid.last().scrollIntoViewIfNeeded();
    await cdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [
      { ...await point(pad), id: 1 }, { ...await point(grid.first()), id: 2 },
    ] });
    await until(() => held.has(36) && held.has(48), 'two pads sound together');
    await banks.getByText('C3').click();
    await until(() => !held.size, 'changing banks releases both fingers including the overlapping pitch');
    await cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
    await page.getByRole('button', { name: 'Full velocity' }).tap();
    await page.setViewportSize({ width: 812, height: 375 });
    await page.locator('.note[data-pitch="56"]:first-child').waitFor();
    await checkLayout(8, 2);
    assert.deepEqual(await pitches(), [56,57,58,59,60,61,62,63,48,49,50,51,52,53,54,55]);
    await page.setViewportSize({ width: 768, height: 1024 });
    await page.locator('.note[data-pitch="79"]').waitFor();
    await checkLayout(8, 4);
    assert.equal(await page.locator('#tabs').evaluate(nav => getComputedStyle(nav).padding), '12px 8px');
    assert.equal(await grid.count(), 32);
    await page.setViewportSize({ width: 375, height: 812 });
    await banks.getByText('C2').tap();
    await pad.waitFor();
    const beforeTap = seen.length;
    await pad.tap();
    await until(() => seen.slice(beforeTap).some(message => message.t === 'off' && message.p === 36), 'touch tap releases the pad');
    assert.equal(seen.slice(beforeTap).find(m => m.t === 'on').v, 1);
    await pointer(pad, 'pointerdown', 6);
    await until(() => held.has(36), 'held pad before project rotation');
    held.clear();
    generation++;
    project(peer, 'play');
    publish(peer, 'tp', { g: generation - 1, bpm: 30 });
    await page.locator('[data-transport="play"]:disabled').waitFor();
    await page.getByText('Project changed.', { exact: false }).waitFor();
    assert.equal(await page.getByRole('button', { name: 'Play', exact: true }).isEnabled(), false);
    assert.equal(await page.getByText('30.00 BPM').count(), 0);
    assert.equal(await action('loop').isDisabled(), true);
    assert.equal(await sections.first().isDisabled(), true);
    const before = seen.length;
    await pointer(pad, 'pointerup', 6);
    await pointer(pad, 'pointerdown', 7);
    await until(() => held.has(36), 'new project permits notes');
    assert.equal(seen.slice(before).some(message => message.t === 'off'), false);

    await page.locator('#tracks').selectOption('8');
    await until(() => selected === 8 && !following, 'track selection is confirmed');
    await banks.getByText('C3').tap();
    const drum = page.locator('.note[data-pitch="48"][aria-label="Synthetic drum"]');
    await drum.waitFor();
    assert.equal(await grid.count(), 16);
    await pointer(drum, 'pointerdown', 10);
    await until(() => held.has(48), 'held bank C3 before disconnect');
    peer.close();
    await until(() => resumed, 'Pads reconnects after a held note');
    assert.deepEqual(resumed, { track: 8, follow: false, screen: 'Pads', fc: true });
    resumed = null;
    assert.equal(held.size, 0);
    const afterResume = seen.length;
    project(peer, 'play');
    await page.locator('#workspace[aria-busy="false"]').waitFor();
    assert.equal(await banks.getByText('C3').getAttribute('aria-pressed'), 'true');
    await pointer(drum, 'pointerup', 10);
    await drum.tap();
    await until(() => seen.slice(afterResume).some(m => m.t === 'off'), 'new tap after reconnect');
    assert.deepEqual(seen.slice(afterResume).filter(m => m.t === 'on' || m.t === 'off')
      .map(m => [m.t, m.p]), [['on', 48], ['off', 48]]);
    await page.getByRole('button', { name: 'Macros', exact: true }).click();
    await page.getByText('40%', { exact: true }).waitFor();
    const followController = page.getByRole('button', { name: 'Follow the controller' });
    assert.equal(await followController.getAttribute('aria-pressed'), 'true');
    await followController.tap();
    await until(() => seen.some(m => m.t === 'mfollow' && !m.on), 'disable hardware follow independently');
    publish(peer, 'foc', knobs);
    await focus.waitFor();
    peer.close();
    await page.getByText('Connection lost.', { exact: false }).waitFor();
    assert.equal(await focus.isVisible(), false);
    assert.equal(await page.locator('#workspace').isVisible(), true);
    assert.equal(await page.locator('#workspace').getAttribute('aria-busy'), 'true');
    assert.equal(await page.locator('#tracks').isEnabled(), false);
    await until(() => resumed, 'closed connection re-authenticates');
    assert.deepEqual(resumed, { track: 8, follow: false, screen: 'Macros', fc: false });
    assert.equal(held.size, 0);
    await page.getByText('Connected · Wi-Fi', { exact: false }).waitFor();
    assert.equal(await page.locator('#tracks').isEnabled(), false);
    generation++;
    selected = 5;
    project(peer);
    await page.getByText('No macro controls on this track.').waitFor();
    assert.equal(await page.locator('#tracks').inputValue(), '5');
    assert.equal(await page.locator('#tracks').isEnabled(), true);
    await page.getByRole('button', { name: 'Play', exact: true }).waitFor();
    resumed = null;
    peer.close();
    await until(() => resumed, 'later reconnect uses the replacement project selection');
    assert.deepEqual(resumed, { track: 5, follow: false, screen: 'Macros', fc: false });
    resumed = null;
    // Upgrade an open tab from the previous shell's per-tab appearance cache.
    await page.evaluate(() => {
      const key = 'ndms-remote-theme';
      const previous = JSON.parse(localStorage.getItem(key));
      sessionStorage.setItem(key, JSON.stringify({ ...previous, unused: 'discard' }));
      localStorage.removeItem(key);
    });
    let resumeScript;
    await page.route('**/client.js', route => { resumeScript = () => route.continue(); });
    await page.reload({ waitUntil: 'commit' });
    await until(() => resumeScript, 'browser requested app script');
    await page.waitForFunction(() => document.readyState !== 'loading');
    assert.equal(await page.evaluate(() => sessionStorage.getItem('ndms-remote-theme')), null);
    await page.waitForFunction(() => getComputedStyle(document.documentElement)
      .getPropertyValue('--background').trim() === '#0B0A09');
    assert.equal(resumed, null);
    await resumeScript();
    await page.unroute('**/client.js');
    await until(() => resumed, 'reload in the same tab re-authenticates');
    assert.equal(resumed.fc, false);
    await page.getByText('Connected · Wi-Fi', { exact: false }).waitFor();
    assert.deepEqual(await page.evaluate(() => Object.keys(localStorage).sort()), [
      'ndms-remote-cc-sliders', 'ndms-remote-keys', 'ndms-remote-macro-follow', 'ndms-remote-open-groups',
      'ndms-remote-pads', 'ndms-remote-phone', 'ndms-remote-session-grid', 'ndms-remote-theme',
    ]);
    assert.deepEqual(await page.evaluate(() => JSON.parse(localStorage.getItem('ndms-remote-open-groups'))), [12]);
    assert.equal(await page.evaluate(() => localStorage.getItem('ndms-remote-session-grid')), 'nota');
    assert.deepEqual(await page.evaluate(() => Object.keys(sessionStorage).sort()), ['ndms-remote-pairing']);
    assert.deepEqual(await page.evaluate(() => JSON.parse(localStorage.getItem('ndms-remote-theme'))), {
      theme: {
        on: {
          dark: true,
          c: { BgApp: '#0B0A09', Panel: '#141310', TextPrimary: '#E9E4D8', Accent: '#D8A03D' },
          r: { card: 1, field: 1 },
        },
        dark: null, light: null, ink: ['#141619', '#EDEFF1'],
      },
      followPhone: false,
    });
    const freshTab = await context.newPage();
    await freshTab.goto(origin);
    await freshTab.getByText('Awaiting pairing', { exact: true }).waitFor();
    assert.deepEqual(await freshTab.evaluate(() => Object.keys(sessionStorage)), []);
    assert.equal(await freshTab.locator('meta[name="theme-color"]').getAttribute('content'), '#0B0A09');
    await freshTab.close();
    assert.deepEqual(await page.evaluate(() => JSON.parse(localStorage.getItem('ndms-remote-keys'))), {
      mode: 'Chords', octave: 3, expressive: true, key: null,
    });
    project(peer);
    await page.locator('[data-screen="Pads"]').tap();
    assert.equal(await banks.getByText('C3').getAttribute('aria-pressed'), 'true');
    assert.equal(await page.getByRole('button', { name: 'Full velocity' }).getAttribute('aria-pressed'), 'true');
    await ccTab.click();
    await sustain.waitFor();
    assert.equal(await sustain.inputValue(), '0');
    assert.equal(await page.getByLabel('Edit Sustain').innerText(), 'Sustain\nCC 64 · Ch 16');
    await page.getByLabel('Edit Sustain').click();
    await page.getByRole('button', { name: 'Remove', exact: true }).click();
    assert.equal(await sustain.count(), 0);
    publish(peer, 'denied', { why: 'forgotten' });
    peer.close();
    await page.getByText('Access revoked.', { exact: false }).waitFor();
    assert.equal(await page.getByRole('button', { name: 'Reconnect' }).count(), 0);
    assert.deepEqual(await page.evaluate(() => Object.keys(sessionStorage)), []);
    assert.equal(await page.evaluate(() => localStorage.getItem('ndms-remote-theme')), null);
    assert.equal((await readTheme()).background, '#141619');

    resumed = null;
    await page.reload();
    await page.getByText('Awaiting pairing', { exact: true }).waitFor();
    assert.equal(resumed, null);
    // Nota Overlays.svelte 16-18 sends the code with its fourth digit.
    await page.locator('#code').fill(code);
    await page.getByText('123.00 BPM').waitFor();
    assert.equal((await readTheme()).scheme, 'light');
    await page.getByRole('button', { name: 'Disconnect', exact: true }).click();
    assert.equal(await video.evaluate(v => v.paused), true);
    assert.deepEqual(await page.evaluate(() => Object.keys(sessionStorage)), []);
    assert.equal(await page.evaluate(() => localStorage.getItem('ndms-remote-theme')), null);
    assert.equal((await readTheme()).background, '#141619');
    await page.evaluate(() => Object.defineProperty(window, 'sessionStorage', {
      get() { throw new DOMException('Disabled', 'SecurityError'); },
    }));
    rejectPair = true;
    // Nota Overlays.svelte 16-18 sends the code with its fourth digit.
    await page.locator('#code').fill(code);
    await page.getByText('Pairing code expired', { exact: false }).waitFor();
    assert.equal(await page.evaluate(() => document.querySelector('#code').value), '');
    assert.deepEqual(errors, []);
    assert.equal(sessionEdits().length, expected.length);
    assert.equal(await page.evaluate(() => document.body.scrollWidth <= innerWidth), true);

    rejectPair = false;
    // Nota Overlays.svelte 16-18 sends the code with its fourth digit.
    await page.locator('#code').fill(code);
    await page.getByText('123.00 BPM').waitFor();
    await page.locator('#appearance-options summary').click();
    await themePreference.selectOption('phone');
    await page.close();
    const reopened = await context.newPage();
    await reopened.goto(origin);
    await reopened.getByText('Awaiting pairing', { exact: true }).waitFor();
    assert.equal(await reopened.locator('#theme-mode').inputValue(), 'phone');
    await reopened.goto(new URL(`/?scan#p=${code}`, origin).href);
    await reopened.getByText('123.00 BPM').waitFor();
    assert.equal(await reopened.locator('#theme-mode').inputValue(), 'phone');
  } finally {
    for (const socket of websocket.clients) socket.terminate();
    websocket.close();
    server.close();
    await browser?.close();
  }
});
