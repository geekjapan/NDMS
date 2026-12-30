// SPDX-License-Identifier: AGPL-3.0-only
// Run with node --test and Playwright Chromium and ws available to Node.
// Expected behaviour follows Nota ea4778c2, src/web/remote/src.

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
const tracks = [
  { id: 5, name: 'Synth', kind: 'inst', dev: 'Synthetic Keys', color: '#416600', mpe: true },
  { id: 8, name: 'Drums', kind: 'drum', dev: 'Synthetic Kit', color: '#952e1c', pads: [[36, 'Kick']] },
  { id: 9, name: 'Voice', kind: 'audio', dev: 'Audio', color: '#0D649B' },
];

/** A host that accepts `code` and `token`, and does what the phone asks for its track. */
async function host({ access = 'control' } = {}) {
  const state = { seen: [], hellos: [], peer: null, lag: 0, refuse: false, access, you: 5, follow: false };
  state.send = (t, extras = {}) => state.peer.send(JSON.stringify({ t, g: 1, ...extras }));
  state.project = (changes = {}) => state.send('proj', {
    rev: 1, host: 'Studio', you: state.you, access: state.access, follow: state.follow, ready: true, scenes: 1,
    tracks, sections: [], ...changes,
  });
  state.of = (...kinds) => state.seen.filter(message => kinds.includes(message.t));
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
    if (state.refuse) return socket.close();
    if (message.t === 'ping') {
      setTimeout(() => socket.send(JSON.stringify({ t: 'pong', c: message.c })), state.lag);
      return;
    }
    if (message.t !== 'pair' && message.t !== 'hello') {
      state.seen.push(message);
      if (message.t === 'track') {
        state.you = message.id;
        state.follow = false;
        state.project();
      }
      return;
    }
    state.hellos.push(message);
    if (message.t === 'pair' ? message.code !== code : message.token !== 'token') {
      socket.send(JSON.stringify({ t: 'denied', why: message.t === 'pair' ? 'code' : 'forgotten' }));
      return socket.close();
    }
    state.peer = socket;
    state.send('welcome', { v: 1, name: message.name, host: 'Studio', conn: 1, via: 'wifi', token: 'token', keep: true });
    state.project();
    state.send('tp', { bpm: 120, pos: 0, play: false });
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

async function until(condition, message) {
  const deadline = Date.now() + 5000;
  while (!condition()) {
    if (Date.now() > deadline) assert.fail(message);
    await new Promise(resolve => setTimeout(resolve, 10));
  }
}

const button = (page, name) => page.getByRole('button', { name, exact: true });
const screen = (page, name) => page.locator(`#tabs [data-screen="${name}"]`).click();
const options = page => page.getByLabel('Remote options').click();

let browser;

/** One phone on one host. `run` gets the page, the host and a way to open the page again. */
async function phone(run, { setup, connect = true, access } = {}) {
  const state = await host({ access });
  const context = await browser.newContext({
    viewport: { width: 375, height: 812 }, hasTouch: true, isMobile: true, serviceWorkers: 'block',
  });
  context.setDefaultTimeout(5000);
  if (setup) await context.addInitScript(setup);
  const errors = [];
  const open = async (path = '/') => {
    const page = await context.newPage();
    page.on('pageerror', error => errors.push(error.message));
    await page.goto(state.origin + path);
    return page;
  };
  try {
    const page = await open(connect ? `/#p=${code}` : '/');
    if (connect) await page.locator('#workspace[aria-busy="false"]').waitFor();
    await run(page, state, open);
    assert.deepEqual(errors, []);
    for (const page of context.pages()) {
      assert.equal(await page.evaluate(() => document.body.scrollWidth <= innerWidth), true, 'nothing overflows');
    }
  } finally {
    await context.close();
    state.close();
  }
}

/** Fingers on `target`, as the browser reports them. Positions are fractions of its box. */
async function touch(page, target) {
  const cdp = await page.context().newCDPSession(page);
  await target.scrollIntoViewIfNeeded();
  const box = await target.boundingBox();
  const point = (x, y) => ({ x: box.x + box.width * x, y: box.y + box.height * y, id: 1 });
  const send = (type, ...points) => cdp.send('Input.dispatchTouchEvent', { type, touchPoints: points });
  return {
    down: (x, y) => send('touchStart', point(x, y)),
    move: (x, y) => send('touchMove', point(x, y)),
    up: () => send('touchEnd'),
  };
}

const cases = {
  'every screen keeps its controls apart at phone and tablet sizes': () => phone(async (page, host) => {
    host.send('who', { p: { 5: ['Aki'] } });
    host.send('learn', { on: true, pend: null });
    host.send('mix', { ch: [[5, .8, -.2, 0, 0, 0]], m: [1, 0, 0] });
    await page.locator('#learn').waitFor();
    for (const [width, height] of [[375, 812], [667, 375], [812, 375], [768, 1024]]) {
      await page.setViewportSize({ width, height });
      for (const screen of ['XY', 'Mixer', 'Macros']) {
        await page.locator(`[data-screen="${screen}"]`).click();
        await page.locator(screen === 'Mixer' ? '.fader' : '#surface').first().waitFor();
        const boxes = await page.evaluate(() => Object.fromEntries(
          ['#learn', '.track-bar', '.transport', '#surface', '#tracks', '.fader', '#previous-track'].map(selector => {
            const box = document.querySelector(selector)?.getBoundingClientRect();
            return [selector, box && { left: box.left, top: box.top, right: box.right, bottom: box.bottom, width: box.width }];
          })));
        const at = `${screen} at ${width}×${height}`;
        const [bar, transport] = [boxes['.track-bar'], boxes['.transport']];
        assert.ok(boxes['#tracks'].width >= 96, `${at} leaves ${boxes['#tracks'].width} px for the track name`);
        assert.ok(bar.right <= transport.left || bar.bottom <= transport.top, `${at} draws the transport over the track`);
        assert.ok(width - boxes['#surface'].right <= 24, `${at} leaves ${width - boxes['#surface'].right} px unused`);
        assert.ok(boxes['#learn'].bottom <= bar.top, `${at} keeps the Learn strip on top`);
        if (screen === 'Mixer') assert.ok(boxes['.fader'].width >= 140, `${at} gives a fader ${boxes['.fader'].width} px`);
      }
    }
  }),
  // Header.svelte 33-42, 101-115, app.svelte.ts 371-378 and 423-427.
  'the header steps through playable tracks and runs its position': () => phone(async (page, host) => {
    const [previous, next] = [button(page, 'Previous track'), button(page, 'Next track')];
    for (const [step, id] of [[next, 8], [next, 9], [next, 5], [previous, 9]]) {
      await step.click();
      await until(() => host.you === id, `the step reaches track ${id}`);
      await page.waitForFunction(id => document.querySelector('#tracks').value === String(id), id);
    }
    await page.locator('#tempo').getByText('1.1', { exact: true }).waitFor();
    await page.getByText('120.00 BPM').waitFor();
    host.send('tp', { bpm: 122.5, pos: 5, play: true });
    await page.getByText('122.50 BPM').waitFor();
    await page.locator('#tempo').getByText('2.4', { exact: true }).waitFor();
    host.send('tp', { bpm: 122.5, pos: 9, play: false });
    await page.locator('#tempo').getByText('3.2', { exact: true }).waitFor();
    // Macros walks every track with its own arrows, as Macros.svelte 126-131.
    await screen(page, 'Macros');
    assert.equal(await previous.count(), 1);
    assert.equal(await next.count(), 1);
  }),

  // Header.svelte 23-30.
  'the header tells the device, the follow state and the other players': () => phone(async (page, host) => {
    const line = page.locator('#track-info');
    await line.getByText('Synthetic Keys', { exact: true }).waitFor();
    host.follow = true;
    host.project();
    await line.getByText('Synthetic Keys · following NDMS', { exact: true }).waitFor();
    host.send('who', { p: { 5: ['Aki', 'Workshop'], 8: ['Mei'] } });
    await line.getByText('Synthetic Keys · following NDMS · with Aki, Workshop', { exact: true }).waitFor();
  }),

  // Header.svelte 68-71 and device.svelte.ts 48-81.
  'the page fills the screen and says when the browser cannot': async () => {
    const name = 'Full-screen page';
    await phone(async page => {
      await button(page, name).click();
      await page.waitForFunction(() => document.fullscreenElement);
      await page.locator('#fullscreen[aria-pressed="true"]').click();
      await page.waitForFunction(() => !document.fullscreenElement);
      await page.locator('#fullscreen[aria-pressed="false"]').waitFor();
    });
    await phone(async page => {
      await button(page, name).click();
      await page.getByText('Add to Home Screen', { exact: false }).waitFor();
    }, { setup: () => {
      for (const key of ['fullscreenEnabled', 'webkitFullscreenEnabled']) {
        Object.defineProperty(Document.prototype, key, { value: false });
      }
    } });
    await phone(async page => {
      assert.equal(await button(page, name).count(), 0);
    }, { setup: () => Object.defineProperty(Navigator.prototype, 'standalone', { value: true }) });
  },

  // app.svelte.ts 292-301, Header.svelte 44-66 and app.svelte.ts 531-535.
  'a slow link is named, averaged and explained': () => phone(async (page, host) => {
    const status = page.locator('#status');
    host.lag = 120;
    await status.getByText(/^Weak · \d+ ms$/).waitFor();
    assert.equal(await status.getAttribute('data-state'), 'weak');
    await button(page, 'About this connection').click();
    const tip = page.locator('#toast');
    await tip.getByText(/^Latency is \d+ ms\. Move closer to the router/).waitFor();
    await tip.waitFor({ state: 'hidden' });
    host.lag = 0;
    await status.getByText(/^Connected · Wi-Fi · \d+ ms$/).waitFor({ timeout: 9000 });
    await button(page, 'About this connection').click();
    await tip.getByText(/^Connected to Studio over Wi-Fi · \d+ ms$/).waitFor();
    // The desktop shows the same average beside the phone.
    host.send('toast', { msg: 'Synthetic message' });
    await tip.getByText('Synthetic message', { exact: true }).waitFor();
  }),

  // Overlays.svelte 30-41 and app.svelte.ts 178-196: 4 s for the first connection.
  'a host that does not answer brings a checklist': () => phone(async (page, host, open) => {
    const help = page.getByText('NDMS isn’t responding', { exact: true });
    host.refuse = true;
    host.peer.close();
    const second = await open();
    const early = second.getByText('NDMS isn’t responding', { exact: true });
    await second.getByText('Connection lost.', { exact: false }).waitFor();
    assert.equal(await early.isVisible(), false);
    await early.waitFor({ timeout: 9000 });
    assert.equal(await help.isVisible(), false, 'a dropped link gets ten seconds');
    await second.getByText('same Wi-Fi', { exact: false }).waitFor();
    host.refuse = false;
    await early.waitFor({ state: 'hidden' });
    await second.locator('#workspace[aria-busy="false"]').waitFor();
    await second.close();
  }),

  // app.svelte.ts 387-395 and Sheets.svelte 109-111.
  'a pad buzzes until haptics are off': () => phone(async (page, host, open) => {
    await screen(page, 'Pads');
    const pad = page.locator('.note').first();
    await pad.tap();
    assert.deepEqual(await page.evaluate(() => window.buzzes), [8]);
    await options(page);
    await page.getByLabel('Haptics on pads').uncheck();
    await options(page);
    await pad.tap();
    await until(() => host.of('on').length === 2, 'the second tap plays');
    assert.deepEqual(await page.evaluate(() => window.buzzes), [8]);
    const again = await open();
    await options(again);
    assert.equal(await again.getByLabel('Haptics on pads').isChecked(), false);
    await again.close();
  }, { setup: () => {
    window.buzzes = [];
    Object.defineProperty(Navigator.prototype, 'vibrate', { value: ms => window.buzzes.push(ms) });
  } }),

  // app.svelte.ts 429-452 and Overlays.svelte 66-71.
  'recording counts in unless the song already plays': () => phone(async (page, host) => {
    const record = button(page, 'Record');
    const count = button(page, 'Cancel count-in');
    const rec = () => host.of('rec').map(message => message.on);
    host.send('tp', { bpm: 100, pos: 0, play: false });
    await page.getByText('100.00 BPM').waitFor();
    await record.click();
    await count.getByText('4', { exact: true }).waitFor();
    await count.getByText('Count-in · recording starts on 1', { exact: true }).waitFor();
    await count.click();
    await count.waitFor({ state: 'hidden' });
    assert.deepEqual(rec(), []);

    await record.click();
    await count.getByText('2', { exact: true }).waitFor();
    assert.deepEqual(rec(), []);
    await until(() => rec().length === 1, 'recording starts after four beats');
    assert.equal(await count.isVisible(), false);
    host.send('tp', { bpm: 100, pos: 0, play: true, rec: true });
    await page.locator('[data-transport="rec"][aria-pressed="true"]').click();
    await until(() => rec().length === 2, 'the same button stops recording');
    host.send('tp', { bpm: 100, pos: 0, play: true, rec: false });
    await page.locator('[data-transport="rec"][aria-pressed="false"]').click();
    await until(() => rec().length === 3, 'a playing song records at once');
    host.send('tp', { bpm: 100, pos: 0, play: false });
    await page.locator('[data-transport="play"][aria-pressed="false"]').waitFor();
    await options(page);
    await page.getByLabel('Count-in before recording').uncheck();
    await options(page);
    await record.click();
    await until(() => rec().length === 4, 'no count-in once it is off');
    assert.deepEqual(rec(), [true, false, true, true]);

    await options(page);
    await page.getByLabel('Count-in before recording').check();
    await options(page);
    // A host that takes no recordings from phones answers at once.
    host.send('tp', { bpm: 101, pos: 0, play: false, arm: false });
    await page.getByText('101.00 BPM').waitFor();
    await record.click();
    await until(() => rec().length === 5, 'no count-in before a refusal');
    assert.equal(await count.isVisible(), false);
    host.send('tp', { bpm: 100, pos: 0, play: false, arm: true });
    await page.getByText('100.00 BPM').waitFor();

    // Losing control of the song takes the count with it.
    await record.click();
    await count.waitFor();
    host.access = 'play';
    host.project();
    await count.waitFor({ state: 'hidden' });
    assert.equal(rec().length, 5);
  }),

  // Sheets.svelte 16-41 and 86-108.
  'the options explain the theme and the Session grid': () => phone(async (page, host) => {
    host.send('theme', {
      on: 'a', dark: 'a', light: 'b', ink: ['#17181A', '#FFFFFF'],
      th: { a: { dark: true, c: {} }, b: { dark: false, c: {} } },
    });
    await options(page);
    const [theme, grid] = [page.locator('#theme-caption'), page.locator('#session-grid-caption')];
    await theme.getByText('As NDMS wears it').waitFor();
    await page.getByLabel('Theme', { exact: true }).selectOption('phone');
    await theme.getByText('NDMS’s light-mode theme').waitFor();
    await grid.getByText('A scene per row, a track per column, as NDMS shows it').waitFor();
    await page.getByLabel('Session grid', { exact: true }).selectOption('across');
    await grid.getByText('A scene per column, a track per row', { exact: true }).waitFor();
  }),

  // Banner.svelte and app.svelte.ts 332-341.
  'every screen tells what MIDI Learn waits for and what it mapped': () => phone(async (page, host) => {
    await screen(page, 'Mixer');
    const banner = page.locator('#learn');
    host.send('learn', { on: true, pend: 'Cutoff' });
    await banner.getByText('NDMS is listening: Cutoff').waitFor();
    await banner.getByText('Pads, keys and the mixer can’t be mapped.', { exact: false }).waitFor();
    host.send('learned', { src: 'Macro 1', dst: 'Cutoff' });
    host.send('learn', { on: true, pend: null });
    await banner.getByText('Mapped Macro 1 → Cutoff').waitFor();
    await banner.getByText('MIDI Learn is on in NDMS').waitFor({ timeout: 9000 });
    host.send('learn', { on: false, pend: null });
    await banner.waitFor({ state: 'hidden' });
  }),

  // Mixer.svelte 46-83 and 137-153, fmt.ts 18-24 and 47.
  'faders move with the finger, reset on a double tap and show values': () => phone(async (page, host) => {
    await screen(page, 'Mixer');
    const mix = (volume, pan) => host.send('mix', { ch: [[5, volume, pan, 0, 0, 0]], m: [1, 0, 0] });
    mix(.5, -.4);
    const row = page.locator('[data-mix="5"]');
    const [volume, pan] = ['vol', 'pan'].map(kind => row.locator(`[data-kind="${kind}"]`));
    const text = control => control.getAttribute('aria-valuetext');
    await row.getByText('−6.0', { exact: true }).waitFor();
    await row.getByText('L20', { exact: true }).waitFor();
    assert.deepEqual([await text(volume), await text(pan)], ['−6.0 dB', 'L20']);

    const sent = t => host.of(t).map(({ v, ph }) => [Math.round(v * 100) / 100, ph]);
    const fader = await touch(page, volume);
    await fader.down(.9, .5);
    await until(() => sent('vol').length === 1, 'the touch starts a gesture');
    assert.deepEqual(sent('vol'), [[.5, 1]], 'the fader stays where it was');
    await fader.move(.5, .5);
    await fader.move(.7, .5);
    await fader.up();
    await until(() => sent('vol').at(-1)[1] === 2, 'the gesture ends');
    // A fifth of the way back, on a scale of 1.5.
    assert.deepEqual(sent('vol').at(-1), [.2, 2]);
    await row.getByText('−14.0', { exact: true }).waitFor();

    await new Promise(resolve => setTimeout(resolve, 400));
    for (const [control, kind, reset] of [[volume, 'vol', 1], [pan, 'pan', 0]]) {
      const before = host.of(kind).length;
      const finger = await touch(page, control);
      for (let tap = 0; tap < 2; tap++) {
        await finger.down(.3, .5);
        await finger.up();
      }
      await until(() => sent(kind).slice(before).some(([v, ph]) => v === reset && ph === 2), `${kind} resets`);
    }
    await row.getByText('0.0', { exact: true }).waitFor();
    await row.getByText('C', { exact: true }).waitFor();
    mix(1.2, .5);
    await row.getByText('+1.6', { exact: true }).waitFor();
    await row.getByText('R25', { exact: true }).waitFor();
    mix(0, 0);
    await row.getByText('−∞', { exact: true }).waitFor();
    await volume.press('ArrowRight');
    await until(() => sent('vol').at(-1)[0] === .01, 'keys still move the fader');
  }),

  // XY.svelte 69-94, 112-124, 169-184.
  'XY remembers Return, glides the parameter home and names its axes': () => phone(async (page, host, open) => {
    const axes = (x, y) => host.send('xy', { id: 5, ok: true, auto: false, x, y });
    await screen(page, 'XY');
    axes({ n: 'Cutoff', d: 'Auto Filter', v: .2, txt: '440 Hz' }, { map: 'Pan' });
    await page.getByText('Mapped in NDMS', { exact: true }).waitFor();
    await page.getByText('Tilt needs a secure (HTTPS) page', { exact: false }).waitFor();
    axes({ n: 'Cutoff', d: 'Auto Filter', v: .2, txt: '440 Hz' }, {});
    await page.getByText('Not assigned', { exact: true }).waitFor();
    axes({ n: 'Cutoff', d: 'Auto Filter', v: .2, txt: '20%' }, { n: 'Resonance', d: 'Auto Filter', v: .4, txt: '40%' });
    await page.getByRole('slider', { name: 'Y · Resonance' }).waitFor();
    await button(page, 'Return').click();

    const finger = await touch(page, page.getByRole('img', { name: 'XY pad' }));
    await finger.down(.8, .2);
    await finger.up();
    await until(() => host.of('xy').at(-1)?.ph === 2, 'the glide ends the gesture');
    const moves = host.of('xy');
    assert.deepEqual([moves[0].ph, moves.filter(({ ph }) => ph === 2).length], [1, 1]);
    const glide = moves.slice(1, -1);
    assert.ok(glide.length > 1 && glide.every(({ ph }) => ph === 0), JSON.stringify(moves));
    for (const [i, move] of glide.entries()) {
      if (i) assert.ok(move.v <= glide[i - 1].v && move.v2 <= glide[i - 1].v2, 'the point only comes nearer');
    }
    assert.deepEqual([moves.at(-1).v, moves.at(-1).v2], [.2, .4]);

    const again = await open();
    await again.locator('#workspace[aria-busy="false"]').waitFor();
    host.send('xy', { id: 5, ok: true, x: { n: 'Cutoff', v: .2 }, y: { n: 'Resonance', v: .4 } });
    await again.locator('[data-xy-hold="false"][aria-pressed="true"]').waitFor();
    await again.close();
  }, { setup: () => Object.defineProperty(window, 'isSecureContext', { value: false }) }),

  // RemoteHub.Apply.cs 175-196: the touch keeps its parameters while someone else edits.
  'an XY drag and a held knob go on through an edit made elsewhere': () => phone(async (page, host) => {
    let rev = 1;
    const edited = () => host.project({ rev: ++rev });
    const axes = () => host.send('xy', { id: 5, ok: true, auto: false,
      x: { n: 'Cutoff', d: 'Auto Filter', v: .2, txt: '440 Hz' }, y: { n: 'Resonance', d: 'Auto Filter', v: .4, txt: '40 %' } });
    await screen(page, 'XY');
    axes();
    await page.getByRole('slider', { name: 'Y · Resonance' }).waitFor();
    const pad = await touch(page, page.getByRole('img', { name: 'XY pad' }));
    await pad.down(.8, .2);
    await until(() => host.of('xy').length === 1, 'the drag starts');
    edited();
    await pad.move(.4, .6);
    axes();
    await pad.move(.3, .7);
    await pad.up();
    await until(() => host.of('xy').at(-1).ph === 2, 'the drag ends');
    const phases = host.of('xy').map(({ ph }) => ph);
    assert.deepEqual([phases[0], phases.filter(ph => ph !== 0).length], [1, 2], 'one drag');
    assert.deepEqual([host.of('xy').at(-1).v, host.of('xy').at(-1).v2].map(v => Math.round(v * 10)), [3, 3]);

    await screen(page, 'Macros');
    host.send('mac', { id: 5, di: 0, pg: 0, devs: ['Synth'], pgs: ['Main'], k: [{ n: 'Cutoff', v: .4, txt: '40 %', a: false }] });
    const knob = await touch(page, page.locator('[data-macro="0"]'));
    await knob.down(.4, .5);
    await until(() => host.of('mac').length > 0, 'the knob is held');
    edited();
    await knob.move(.7, .5);
    await knob.up();
    await until(() => host.of('mac').at(-1).ph === 2, 'the knob is released');
    assert.deepEqual(host.of('mac').map(({ ph }) => ph).filter(ph => ph !== 0), [1, 2]);
  }),

  // Macros.svelte 131 and RemoteHub.Apply.cs 175-178: a finger keeps its knob while the page turns.
  'a held knob stays under the finger while the controller turns the page': () => phone(async (page, host) => {
    await screen(page, 'Macros');
    const show = (pg, n) => host.send('mac', { id: 5, di: 0, pg, devs: ['Synth'], pgs: ['Main', 'Filter'],
      k: [{ n, v: .4, txt: '40 %', a: false }] });
    show(0, 'Cutoff');
    const knob = await touch(page, page.locator('[data-macro="0"]'));
    await knob.down(.5, .5);
    await until(() => host.of('mac').length > 0, 'the knob is held');
    show(1, 'Drive');
    await page.waitForFunction(() => document.querySelector('[aria-label="Macro page"]') !== null);
    await knob.move(.5, .1);
    await until(() => host.of('mac').some(({ ph }) => ph === 0), 'the knob still turns');
    assert.equal(await page.getByRole('slider', { name: 'Cutoff' }).count(), 1, 'the held knob stays');
    await knob.up();
    await page.getByRole('slider', { name: 'Drive' }).waitFor();
    const sent = host.of('mac');
    assert.deepEqual(sent.map(({ ph }) => ph).filter(ph => ph !== 0), [1, 2], 'one touch');
    assert.ok(sent.at(-1).v > .4, 'the host hears where the knob was left');

    // Another track has other knobs, so the touch ends there. The host keeps what it reached.
    const next = await touch(page, page.locator('[data-macro="0"]'));
    await next.down(.5, .5);
    await until(() => host.of('mac').at(-1).ph === 1, 'the next touch starts');
    host.project({ you: 6 });
    await page.locator('[data-macro="0"]').waitFor({ state: 'detached' });
    const before = host.of('mac').length;
    await next.move(.5, .2);
    await next.up();
    assert.equal(host.of('mac').length, before, 'nothing goes to the other track');
  }),

  // Macros.svelte 175.
  'a dot marks each automated knob': () => phone(async (page, host) => {
    await screen(page, 'Macros');
    const knobs = automated => host.send('mac', {
      id: 5, di: 0, pg: 0, devs: ['Synth'], pgs: ['Main'],
      k: [{ n: 'Cutoff', v: .4, txt: '40%', a: automated }, { n: 'Drive', v: .1, txt: '10%', a: false },
        { n: 'Old', v: .1, a: true, map: 'Pan' }],
    });
    knobs(true);
    const marks = () => page.locator('.macro-row').evaluateAll(rows => rows.map(row => row.hasAttribute('data-automated')));
    await page.locator('.macro-row[data-automated]').waitFor();
    assert.deepEqual(await marks(), [true, false, false]);
    assert.equal(await page.getByRole('slider', { name: 'Cutoff' }).getAttribute('aria-description'), 'Automated');
    const knob = await page.locator('[data-macro="0"]').elementHandle();
    knobs(false);
    await page.locator('.macro-row[data-automated]').waitFor({ state: 'detached' });
    assert.ok(await knob.evaluate(input => input.isConnected), 'the knob under a finger stays');
  }),

  // Empty.svelte and app.svelte.ts 346-361.
  'an audio track offers the transport and another track': () => phone(async (page, host) => {
    assert.equal(await page.locator('#transport-tools').isVisible(), false);
    await page.locator('#tracks').selectOption('9');
    await page.getByText('Voice is an audio track', { exact: true }).waitFor();
    await page.locator('#transport-tools').waitFor();
    // app.svelte.ts 337. Another screen puts the transport away.
    await screen(page, 'Mixer');
    assert.equal(await page.locator('#transport-tools').isVisible(), false);
    assert.equal(await page.locator('#tempo').getAttribute('aria-expanded'), 'false');
    await screen(page, 'Keys');
    await button(page, 'Choose another track').click();
    await page.locator('#tracks:focus').waitFor();
    await page.locator('#tracks').selectOption('8');
    await page.locator('.note').first().waitFor();
    // Stepping onto it from Macros stays on Macros.
    await screen(page, 'Macros');
    host.you = 9;
    host.project();
    await page.waitForFunction(() => document.querySelector('#tracks').value === '9');
    assert.equal(await page.locator('#transport-tools').isVisible(), false);
  }),

  // app.svelte.ts 57-63, 97-110, 156-159 and 310-318.
  'the phone keeps its name, screen, track and follow choice': () => phone(async (page, host, open) => {
    const { name, model, track, follow } = host.hellos[0];
    assert.deepEqual({ name, model, track, follow }, { name: 'iPhone', model: 'iPhone', track: 0, follow: false });
    await options(page);
    await page.getByLabel('Player name').fill('Stage left');
    await page.getByLabel('Player name').press('Enter');
    await until(() => host.of('name').length === 1, 'the name reaches the host');
    await options(page);
    await page.locator('#tracks').selectOption('8');
    await screen(page, 'Mixer');
    await until(() => host.of('sub').some(({ s }) => s === 'Mixer'), 'the screen reaches the host');
    await page.close();

    page = await open();
    await page.locator('#tabs [data-screen="Mixer"][aria-pressed="true"]').waitFor();
    const { name: kept, track: last, follow: following, screen: shown } = host.hellos[1];
    assert.deepEqual([kept, last, following, shown], ['Stage left', 8, false, 'Mixer']);
    await options(page);
    assert.equal(await page.getByLabel('Player name').inputValue(), 'Stage left');
  }, { setup: () => Object.defineProperty(Navigator.prototype, 'userAgent', {
    value: 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X)',
  }) }),

  // Overlays.svelte 16-18.
  'the fourth digit sends the pairing code': () => phone(async (page, host) => {
    const field = page.getByLabel('Pairing code');
    await field.pressSequentially('48 2');
    assert.equal(host.hellos.length, 0);
    await field.pressSequentially('1');
    await page.locator('#workspace[aria-busy="false"]').waitFor();
    assert.deepEqual(host.hellos.map(({ t, code }) => [t, code]), [['pair', code]]);
  }, { connect: false }),

  // Pads.svelte 197-199, Header.svelte 73-84 and Mixer.svelte 85-88.
  'hints explain Repeat and a phone that may only play': () => phone(async (page, host) => {
    await screen(page, 'Pads');
    await button(page, 'Repeat').click();
    await page.getByText('Hold a pad and slide up or down for the rate, sideways to bend.', { exact: true }).waitFor();
    await page.locator('#tracks').selectOption('8');
    await page.getByText('Hold a pad and slide up or down for the rate.', { exact: true }).waitFor();
    await button(page, 'Repeat').click();
    await page.getByText('Hold a pad', { exact: false }).waitFor({ state: 'hidden' });

    host.access = 'play';
    host.project();
    const only = page.locator('#surface').getByText('NDMS lets this phone play notes only.', { exact: true });
    for (const name of ['Mixer', 'Scenes', 'Macros']) {
      await screen(page, name);
      await only.waitFor();
    }
    await screen(page, 'Keys');
    assert.equal(await only.count(), 0);
    host.access = 'control';
    host.project();
    await screen(page, 'Mixer');
    await only.waitFor({ state: 'detached' });
  }),
};

test('Each control of Nota Remote answers on the phone', { timeout: 90_000, concurrency: 5 }, async t => {
  browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE });
  try {
    await Promise.all(Object.entries(cases).map(([name, run]) => t.test(name, run)));
  } finally {
    await browser.close();
  }
});
