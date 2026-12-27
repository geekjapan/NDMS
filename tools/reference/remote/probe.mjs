// SPDX-License-Identifier: AGPL-3.0-only

import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { createRequire } from 'node:module';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';

const require = createRequire(import.meta.url);
const [pinnedFixture, embeddedFixture] = process.argv.slice(2);
const track = 'Synthetic Browser Track';

function check(value) {
  if (!value) throw new Error('Remote compatibility check failed');
}

async function until(query) {
  const deadline = Date.now() + 5000;
  while (Date.now() < deadline) {
    const found = await query();
    if (found) return found;
    await delay(15);
  }
  throw new Error('Remote compatibility check timed out');
}

function startFixture(executable) {
  const child = spawn(executable, [], { stdio: ['pipe', 'pipe', 'ignore', 'pipe'] });
  const records = [];
  let failed = false;
  child.on('error', () => { failed = true; });
  child.stdin.on('error', () => { failed = true; });
  const exited = once(child, 'close');
  const privateLines = createInterface({ input: child.stdio[3] });
  createInterface({ input: child.stdout }).on('line', line => {
    try { records.push({ ...JSON.parse(line), received: performance.now() }); } catch { failed = true; }
  });
  const command = value => child.stdin.write(value + '\n');
  const response = async (value, type) => {
    const from = records.length;
    command(value);
    return until(() => {
      check(!failed && child.exitCode === null);
      return records.slice(from).find(record => record.type === type);
    });
  };
  return {
    records,
    actionCount: () => records.filter(record => record.type === 'action').length,
    ready: () => until(() => {
      check(!failed && child.exitCode === null);
      return records.find(record => record.type === 'ready');
    }),
    clients: () => response('clients', 'clients'),
    level: () => response('level', 'level'),
    undo: () => response('undo', 'level'),
    measure: () => response('measure', 'measuring'),
    end: () => response('end', 'ended'),
    owner: (action, connection) => response(`${action} ${connection}`, 'owner'),
    async pairInto(fill) {
      const pending = once(privateLines, 'line');
      command('pair');
      const result = await Promise.race([pending, exited.then(() => null), delay(5000, null, { ref: false })]);
      check(result?.[0].length === 4);
      await fill(result[0]);
    },
    async close() {
      if (child.exitCode === null && !child.killed) child.stdin.end('quit\n');
      if (await Promise.race([exited.then(() => false), delay(1500, true, { ref: false })])) {
        child.kill('SIGKILL');
        await exited;
      }
    },
  };
}

async function makeClient(browser, origin, pinned) {
  const context = await browser.newContext({
    viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, serviceWorkers: 'block',
  });
  const page = await context.newPage();
  page.setDefaultTimeout(5000);
  let fault = false;
  let sockets = 0;
  let welcomes = 0;
  const socketErrors = [];
  const handshakes = [];
  const sent = [];
  const policies = [];
  page.on('pageerror', () => { fault = true; });
  page.on('websocket', ws => {
    sockets++;
    ws.on('socketerror', error => socketErrors.push(/ERR_[A-Z_]+/.exec(error)?.[0] ?? 'socket error'));
    const url = new URL(ws.url());
    if (url.href !== 'ws://' + new URL(origin).host + '/ws') fault = true;
    ws.on('framesent', ({ payload }) => {
      if (typeof payload !== 'string') return;
      const type = /^\{"t":"(pair|hello|on|off|panic|play|stop)"/.exec(payload)?.[1];
      if (type) sent.push(type);
    });
    ws.on('framereceived', ({ payload }) => {
      if (typeof payload !== 'string') return;
      if (/"t":"welcome"/.test(payload)) welcomes++;
      if (/"t":"proj"/.test(payload)) {
        const policy = /"access":"(play|control)"/.exec(payload)?.[1];
        if (policy) policies.push(policy);
      }
    });
  });
  await context.route('**/*', route => new URL(route.request().url()).origin === origin
    ? route.continue() : route.abort());
  const cdp = await context.newCDPSession(page);
  await cdp.send('Network.enable');
  cdp.on('Network.webSocketHandshakeResponseReceived', event => handshakes.push(event.response.status));
  const keys = page.locator(pinned ? '[data-t^="n"]' : '[data-pitch]');
  const player = page.locator(pinned ? 'button.play' : '[data-transport="play"]');
  const stop = page.getByRole('button', { name: 'Stop', exact: true });

  async function available() {
    if (pinned) {
      await page.getByText(track, { exact: true }).first().waitFor();
    } else {
      await page.locator('#workspace').waitFor();
      await page.getByRole('button', { name: 'Keys', exact: true }).click();
      check(await page.locator('#tracks option').first().textContent() === track);
    }
    await keys.first().waitFor();
  }

  return {
    sent,
    policies,
    player,
    stop,
    fault: () => fault,
    async status() {
      const dom = await page.evaluate(() => ({
        mounted: !!document.querySelector('header'),
        pairingForm: !!document.querySelector('.cover input, #code'),
      }));
      console.error(JSON.stringify({ ...dom, sockets, handshakes, socketErrors, fault }));
    },
    async pair(server, phase) {
      stage = phase + ' navigation';
      await page.goto(origin);
      stage = phase + ' private pairing pipe';
      await server.pairInto(async value => {
        stage = phase + ' pairing form';
        if (pinned) {
          try {
            await page.locator('.cover input').waitFor({ state: 'attached' });
          } catch {
            await this.status();
            throw new Error('No pairing control');
          }
          stage = phase + ' pairing form entry';
          await page.locator('.cover input').fill(value);
        } else {
          await page.locator('#code').fill(value);
          await page.getByRole('button', { name: 'Connect', exact: true }).click();
        }
      });
      stage = phase + ' paired controls';
      await available();
      stage = phase + ' handshake receipt';
      check(!(new URL(page.url()).hash));
      check(sent.filter(type => type === 'pair').length === 1);
    },
    async blocked(verb) {
      const control = verb === 'play' ? player : stop;
      if (pinned) {
        await control.click();
        await page.getByRole('status').filter({ hasText: 'play notes only' }).waitFor();
      } else {
        check(!(await control.isEnabled()));
      }
    },
    async select(name) {
      await page.getByRole('button', { name, exact: true }).click();
    },
    async dragVolume() {
      const volume = page.locator(pinned ? '.mixer .strips .fader' : '[data-mix] [data-kind="vol"]').first();
      await volume.scrollIntoViewIfNeeded();
      const box = await volume.boundingBox();
      check(box);
      const move = (type, offset) => cdp.send('Input.dispatchTouchEvent', {
        type,
        touchPoints: [{
          id: 1,
          x: box.x + box.width * (pinned ? 0.5 : offset),
          y: box.y + box.height * (pinned ? 1 - offset : 0.5),
        }],
      });
      await move('touchStart', 0.62);
      await move('touchMove', 0.54);
      await move('touchMove', 0.36);
    },
    async playing() {
      await page.waitForFunction(selector =>
        document.querySelector(selector)?.getAttribute('aria-pressed') === 'true',
      pinned ? 'button.play' : '[data-transport="play"]');
    },
    async down(count = 1) {
      const touchPoints = [];
      for (let i = 0; i < count; i++) {
        const key = keys.nth(i);
        await key.scrollIntoViewIfNeeded();
        const box = await key.boundingBox();
        check(box);
        touchPoints.push({ id: i + 1, x: box.x + box.width / 2, y: box.y + box.height / 2 });
      }
      const started = performance.now();
      await cdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints });
      return started;
    },
    cancel: () => cdp.send('Input.dispatchTouchEvent', { type: 'touchCancel', touchPoints: [] }),
    rotate: landscape => page.setViewportSize(landscape
      ? { width: 844, height: 390 } : { width: 390, height: 844 }),
    up: () => cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] }),
    async releaseAll() {
      if (pinned) {
        // Trigger the old client's real visibility handler in isolated headless Chromium.
        await page.evaluate(() => {
          Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'hidden' });
          document.dispatchEvent(new Event('visibilitychange'));
          delete document.visibilityState;
        });
      } else {
        await page.getByRole('button', { name: 'Release notes', exact: true }).click();
        await until(() => sent.includes('panic'));
      }
    },
    async rejoin() {
      const reconnect = page.getByRole('button', { name: pinned ? 'Connect again' : 'Reconnect', exact: true });
      const before = welcomes;
      await reconnect.click();
      await until(() => sent.includes('hello') && welcomes > before);
      await reconnect.waitFor({ state: 'hidden' });
      await available();
      check(sent.filter(type => type === 'pair').length === 1);
    },
    close: () => context.close(),
  };
}

let stage = 'startup';
let browser;
try {
  const { chromium } = require(process.env.PLAYWRIGHT_MODULE ?? 'playwright');
  check(pinnedFixture && embeddedFixture);
  browser = await chromium.launch({
    headless: true,
    executablePath: process.env.CHROMIUM_EXECUTABLE || undefined,
    args: [
      '--disable-background-networking', '--disable-component-update', '--disable-sync',
      '--no-proxy-server', '--mute-audio', '--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1',
    ],
  });
  for (const [kind, executable] of [['pinned Svelte', pinnedFixture], ['embedded NDMS', embeddedFixture]]) {
    const pinned = kind === 'pinned Svelte';
    const server = startFixture(executable);
    let first;
    let second;
    const actions = () => server.records.filter(record => record.type === 'action');
    const expect = async (action, connection, mark) => {
      const row = await until(() => actions().slice(mark)
        .find(event => event.action === action && event.connection === connection));
      return row.pitch;
    };
    try {
      stage = `${kind}: pair first client`;
      const { port } = await server.ready();
      check(Number.isInteger(port) && port > 0 && port < 65536);
      const origin = 'http://127.0.0.1:' + port;
      first = await makeClient(browser, origin, pinned);
      await first.pair(server, stage);
      const one = (await server.clients()).clients;
      check(one.length === 1 && !one[0].control);
      const a = one[0].connection;

      stage = `${kind}: pair second client`;
      second = await makeClient(browser, origin, pinned);
      await second.pair(server, stage);
      const pair = await server.clients();
      check(pair.total === 2 && pair.clients.length === 2 && pair.clients.every(client => !client.control));
      const b = pair.clients.find(client => client.connection !== a).connection;

      stage = `${kind}: note attack and release`;
      let mark = server.actionCount();
      await first.down();
      const pitch = await expect('on', a, mark);
      check(Number.isInteger(pitch) && pitch >= 0 && pitch <= 127);
      await first.up();
      check(await expect('off', a, mark) === pitch);
      check(actions().slice(mark).map(event => event.action).join(',') === 'on,off');

      stage = `${kind}: touch to host over loopback`;
      const arrivals = [];
      const outputs = [];
      const pcm = type => server.records.filter(row => row.type === type);
      await server.measure();
      for (let i = 0; i < 40; i++) {
        mark = server.actionCount();
        const started = await first.down();
        check(await expect('on', a, mark) === pitch);
        arrivals.push(actions()[mark].received - started);
        const attack = await until(() => pcm('attack')[i]);
        check(attack.received >= actions()[mark].received);
        outputs.push(attack.received - started);
        await first.up();
        check(await expect('off', a, mark) === pitch);
        check(actions().length === mark + 2);
        const quiet = await until(() => pcm('quiet')[i]);
        check(quiet.received >= actions()[mark + 1].received);
        check(pcm('quiet').length === i + 1 && pcm('attack').length === i + 1);
      }
      await server.end();
      arrivals.sort((x, y) => x - y);
      const p95 = arrivals[Math.ceil(arrivals.length * 0.95) - 1];
      console.log(`Loopback ${kind}: ${arrivals.length} touches, dispatch through host report p95=${p95.toFixed(2)} ms, max=${arrivals.at(-1).toFixed(2)} ms`);

      outputs.sort((x, y) => x - y);
      const audioP95 = outputs[Math.ceil(outputs.length * 0.95) - 1];
      console.log(`Loopback ${kind}: ${outputs.length} touches, dispatch through software PCM p95=${audioP95.toFixed(2)} ms, max=${outputs.at(-1).toFixed(2)} ms`);

      stage = `${kind}: play blocked and then authorized`;
      mark = server.actionCount();
      await first.blocked('play');
      check(!first.sent.includes('play'));
      await server.owner('grant', a);
      await until(() => first.policies.at(-1) === 'control');
      stage = `${kind}: commit one mixer gesture and undo on the host`;
      await first.select('Mixer');
      const original = await server.level();
      check(original.volume === 1 && !original.canUndo);
      await first.dragVolume();
      await first.up();
      const changed = await until(async () => {
        const level = await server.level();
        return level.canUndo && !level.previews && level;
      });
      check(changed.volume > 0 && changed.volume < original.volume);
      check(changed.canUndo && !changed.previews);
      const restored = await server.undo();
      check(restored.volume === original.volume && !restored.canUndo);
      await first.select('Keys');

      stage = `${kind}: revoke access while a fader is held`;
      await server.owner('grant', b);
      await until(() => second.policies.at(-1) === 'control');
      await second.select('Mixer');
      await second.dragVolume();
      await until(async () => (await server.level()).previews === 1);
      await server.owner('restrict', b);
      await until(() => second.policies.at(-1) === 'play');
      await second.up();
      const afterRevocation = await server.level();
      check(!afterRevocation.previews && !afterRevocation.canUndo && afterRevocation.volume === original.volume);
      await second.select('Keys');

      stage = `${kind}: authorized play`;
      await first.player.click();
      await expect('play', a, mark);
      await first.playing();
      await second.playing();
      await second.blocked('stop');
      check(!second.sent.includes('stop'));
      check(actions().slice(mark).map(event => event.action).join(',') === 'play');

      stage = `${kind}: release every held note`;
      mark = server.actionCount();
      await first.down(2);
      const collectPitches = action => actions().slice(mark)
        .filter(event => event.action === action && event.connection === a).map(event => event.pitch);
      const both = action => {
        const pitches = collectPitches(action);
        return pitches.length === 2 && pitches.sort((left, right) => left - right);
      };
      const held = await until(() => both('on'));
      check(held[0] !== held[1]);
      await first.releaseAll();
      const released = await until(() => both('off'));
      check(released.every((pitch, index) => pitch === held[index]));
      await first.up();
      check(actions().slice(mark).map(event => event.action).join(',') === 'on,on,off,off');

      stage = `${kind}: rotate with two fingers down, cancel, and return to portrait`;
      mark = server.actionCount();
      await first.down(2);
      const pressed = await until(() => both('on'));
      await first.rotate(true);
      await first.cancel();
      const cancelled = await until(() => both('off'));
      check(cancelled.every((pitch, index) => pitch === pressed[index]));
      await first.rotate(false);
      check(actions().slice(mark).map(event => event.action).join(',') === 'on,on,off,off');

      stage = `${kind}: disconnect one of two held clients`;
      mark = server.actionCount();
      await first.down();
      const firstHeld = await expect('on', a, mark);
      await second.down();
      const secondHeld = await expect('on', b, mark);
      check(secondHeld === firstHeld);
      await server.owner('drop', a);
      check(await expect('off', a, mark) === firstHeld);
      check(!actions().slice(mark).some(event => event.action === 'off' && event.connection === b));
      await second.up();
      check(await expect('off', b, mark) === secondHeld);
      await first.up();
      check(actions().slice(mark).length === 4);

      stage = `${kind}: reconnect with prior approval`;
      await first.rejoin();
      stage = `${kind}: resumed peer identity`;
      const resumed = await server.clients();
      check(resumed.total === 2 && resumed.clients.length === 2);
      const rebound = resumed.clients.find(client => client.connection !== b);
      check(rebound.connection !== a && rebound.control);
      stage = `${kind}: resumed playback control`;
      await first.playing();
      mark = server.actionCount();
      await first.stop.click();
      await expect('stop', rebound.connection, mark);

      stage = `${kind}: owner restores play-only access`;
      await server.owner('restrict', rebound.connection);
      await until(() => first.policies.at(-1) === 'play');
      const playPackets = first.sent.filter(type => type === 'play').length;
      await first.blocked('play');
      check(first.sent.filter(type => type === 'play').length === playPackets);
      check(actions().slice(mark).map(event => event.action).join(',') === 'stop');
      check(!first.fault() && !second.fault());
      const release = kind === 'pinned Svelte' ? 'visibility release' : 'panic packet';
      console.log(`PASS ${kind}: pair, note on/off, ${release}, owner permissions, mixer undo and revoke, shared transport, rotation and touch cancellation, peer-isolated disconnect, reconnect`);
    } finally {
      await Promise.all([first?.close(), second?.close()]);
      await server.close();
    }
  }
} catch {
  // Playwright exceptions can contain operation arguments. Report a fixed, secret-free stage only.
  console.error(`FAIL Remote browser compatibility at ${stage}`);
  process.exitCode = 1;
} finally {
  await browser?.close();
}
