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
  const token = Buffer.from(crypto.getRandomValues(new Uint8Array(32))).toString('base64url');
  const tracks = [
    { id: 5, name: 'Test Synth', kind: 'inst', color: '#416600' },
    { id: 8, name: 'Test Drums', kind: 'drum', color: '#952e1c' },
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
  let peer;
  let resumed;
  let selected = 5;
  let following = true;
  let rejectPair = false;

  const publish = (ws, t, extras = {}) => ws.send(JSON.stringify({ t, g: generation, ...extras }));
  const project = (ws, access = 'control') => publish(ws, 'proj', {
    host: 'Synthetic Host', tracks, you: selected, access, follow: following, ready: true,
    sections: [['Start', 0], ['Verse', 8], ['Outro', 28]],
  });
  const macro = (ws, id, name, txt) => publish(ws, 'mac', {
    id, di: 0, pg: 0, devs: ['Synth'], pgs: ['Main'], k: [{ n: name, v: 0.4, txt }],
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
          resumed = { track: message.track, follow: message.follow, screen: message.screen };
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
        project(ws);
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

    const more = page.locator('#tempo');
    await more.click();
    const action = t => page.locator(`[data-transport="${t}"]`);
    const sections = page.locator('#sections button');
    await sections.first().waitFor();
    assert.equal(await action('undo').isDisabled(), true);
    publish(peer, 'tp', { bpm: 123, pos: 10.5, play: true, met: true, loop: false, can: true });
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
    await sections.nth(1).press('Shift+Enter');
    await until(() => seen.some(m => m.t === 'loop' && !m.on), 'existing range is toggled off');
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

    await page.getByRole('button', { name: 'Macros', exact: true }).click();
    await page.getByText('40%', { exact: true }).waitFor();
    const knob = page.locator('[data-macro="0"]');
    await pointer(knob, 'pointerdown', 5);
    await pointer(knob, 'pointerup', 5);
    await until(() => seen.some(({ t, ph, di, pg }) => t === 'mac' && ph === 2 && di === 0 && pg === 0), 'macro release includes device and page');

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
    await page.getByText('125.0 BPM').waitFor();
    await page.locator('#follow').uncheck();
    await until(() => !following, 'host received the follow change after the stale events');
    assert.equal(edits(), beforeStale);
    assert.equal(await page.getByText('55%').count(), 1);
    assert.equal(await page.getByText('99%').count(), 0);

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
      on: 'studio', ink: ['#141619', '#EDEFF1'], th: {
        studio: {
          dark: true, font: 'Untrusted Font', r: { card: 8, field: 4 },
          c: { BgApp: '#141619', Panel: '#1F2226', TextPrimary: '#EDEFF1', Accent: '#FFB775' },
        },
      },
    });
    publish(peer, 'tp', { bpm: 126 });
    await page.getByText('126.0 BPM').waitFor();
    const { font, ...studio } = await readTheme();
    assert.deepEqual(studio, {
      scheme: 'dark', background: '#141619', accent: '#FFB775', ink: '#141619',
      surfaceRadius: '8px', buttonRadius: '4px',
    });
    assert.ok(font.includes('system-ui'));

    publish(peer, 'theme', {
      on: 'classic', ink: ['#141619', '#EDEFF1'], th: {
        classic: {
          dark: true, r: { card: 1, field: 1 },
          c: { BgApp: '#0B0A09', Panel: '#141310', TextPrimary: '#E9E4D8', Accent: '#D8A03D' },
        },
      },
    });
    publish(peer, 'tp', { bpm: 128 });
    await page.getByText('128.0 BPM').waitFor();
    const classic = await readTheme();
    assert.equal(classic.background, '#0B0A09');
    assert.equal(classic.accent, '#D8A03D');
    assert.equal(classic.surfaceRadius, '1px');
    assert.equal(classic.buttonRadius, '1px');

    publish(peer, 'theme', {
      on: 'bad', th: { bad: {
        dark: true, r: { card: 90, field: 'url(https://invalid.example)' },
        c: { BgApp: '#12190f', Panel: 'url(https://invalid.example)', Accent: '#12190f' },
      } },
    });
    publish(peer, 'tp', { bpm: 127 });
    await page.getByText('127.0 BPM').waitFor();
    const fallback = await readTheme();
    assert.equal(fallback.background, '#12190f');
    assert.equal(fallback.accent, '#d2f27d');
    assert.equal(fallback.buttonRadius, '8px');
    assert.ok(Math.abs(parseFloat(fallback.surfaceRadius) - 14.4) < 0.01);

    await page.locator('#tracks').selectOption('5');
    await until(() => selected === 5 && !following, 'choosing a track stops following the host');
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
    assert.equal(await action('loop').isDisabled(), true);
    assert.equal(await sections.first().isDisabled(), true);
    const before = seen.length;
    await pointer(pad, 'pointerup', 6);
    await pointer(pad, 'pointerdown', 7);
    await until(() => held.has(36), 'new project permits notes');
    assert.equal(seen.slice(before).some(message => message.t === 'off'), false);

    await page.locator('#tracks').selectOption('8');
    await until(() => selected === 8 && !following, 'track selection is confirmed');
    await page.getByRole('button', { name: 'Macros', exact: true }).click();
    await page.getByText('40%', { exact: true }).waitFor();
    peer.close();
    await page.getByText('Connection lost.', { exact: false }).waitFor();
    assert.equal(await page.locator('#workspace').isVisible(), true);
    assert.equal(await page.locator('#workspace').getAttribute('aria-busy'), 'true');
    assert.equal(await page.locator('#tracks').isEnabled(), false);
    await until(() => resumed, 'closed connection re-authenticates');
    assert.deepEqual(resumed, { track: 8, follow: false, screen: 'Macros' });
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
    assert.deepEqual(resumed, { track: 5, follow: false, screen: 'Macros' });
    resumed = null;
    await page.reload();
    await until(() => resumed, 'reload in the same tab re-authenticates');
    await page.getByText('Connected · Wi-Fi', { exact: false }).waitFor();
    assert.equal(await page.evaluate(() => localStorage.length), 0);
    publish(peer, 'denied', { why: 'forgotten' });
    peer.close();
    await page.getByText('Access revoked.', { exact: false }).waitFor();
    assert.equal(await page.getByRole('button', { name: 'Reconnect' }).count(), 0);

    resumed = null;
    await page.reload();
    await page.getByText('Awaiting pairing', { exact: true }).waitFor();
    assert.equal(resumed, null);
    await page.evaluate(() => Object.defineProperty(window, 'sessionStorage', {
      get() { throw new DOMException('Disabled', 'SecurityError'); },
    }));
    rejectPair = true;
    await page.locator('#code').fill(code);
    await page.getByRole('button', { name: 'Connect', exact: true }).click();
    await page.getByText('Pairing code expired', { exact: false }).waitFor();
    assert.equal(await page.evaluate(() => document.querySelector('#code').value), '');
    assert.deepEqual(errors, []);
    assert.equal(sessionEdits().length, expected.length);
    assert.equal(await page.evaluate(() => document.body.scrollWidth <= innerWidth), true);
  } finally {
    for (const socket of websocket.clients) socket.terminate();
    websocket.close();
    server.close();
    await browser?.close();
  }
});
