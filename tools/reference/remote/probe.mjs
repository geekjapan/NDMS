// SPDX-License-Identifier: AGPL-3.0-only

import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { createRequire } from 'node:module';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';

const require = createRequire(import.meta.url);
const [pinnedFixture, embeddedFixture] = process.argv.slice(2);
const track = 'Synthetic Browser Track';
const alternate = 'Synthetic Alternate Track';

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
    selectHostTrack: secondary => response(secondary ? 'host-alternate' : 'host-primary', 'selection'),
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
  await page.addInitScript(() => {
    // Close the real socket without an owner kick, so the client's automatic retry runs.
    window.WebSocket = class extends WebSocket {
      constructor(...args) {
        super(...args);
        const interrupt = () => this.close();
        const delayedMix = [];
        this.addEventListener('message', event => {
          if (document.documentElement.hasAttribute('data-fixture-hold-mix') &&
              JSON.parse(event.data).t === 'mix') {
            delayedMix.push(event.data);
            event.stopImmediatePropagation();
          }
        });
        const resumeMix = () => {
          for (const data of delayedMix.splice(0)) {
            this.dispatchEvent(new MessageEvent('message', { data }));
          }
        };
        window.addEventListener('fixture-interrupt', interrupt);
        window.addEventListener('fixture-resume-mix', resumeMix);
        this.addEventListener('close', () => {
          window.removeEventListener('fixture-interrupt', interrupt);
          window.removeEventListener('fixture-resume-mix', resumeMix);
        });
      }
    };
  });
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
  const trackPicker = page.locator('#tracks');
  const mixerFader = kind => page.locator(pinned
    ? '.mixer .strips .fader' : `[data-mix] [data-kind="${kind}"]`).first();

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
    async selectTrack(name) {
      if (pinned) {
        await page.getByRole('button', { name: 'Choose the track to play' }).click();
        await page.getByRole('dialog', { name: 'Play on track' }).getByText(name, { exact: true }).click();
      } else {
        await trackPicker.selectOption({ label: name });
      }
    },
    async followHost() {
      if (pinned) {
        await page.getByRole('button', { name: 'Choose the track to play' }).click();
        const follow = page.getByRole('dialog', { name: 'Play on track' }).locator('.toggle');
        if (!await follow.locator('.switch.on').count()) await follow.click();
        await page.getByRole('button', { name: 'Close', exact: true }).click({ position: { x: 10, y: 10 } });
      } else {
        await page.locator('#follow').check();
      }
    },
    async selectedTrack(name, follow) {
      await page.waitForFunction(({ pinned, name, follow }) => {
        if (pinned) {
          const picker = document.querySelector('header .picker');
          return picker?.querySelector('.name')?.textContent === name &&
            picker.querySelector('.sub')?.textContent.includes('following Nota') === follow;
        }
        return document.querySelector('#tracks')?.selectedOptions[0]?.text === name &&
          document.querySelector('#follow')?.checked === follow;
      }, { pinned, name, follow });
    },
    async theme(dark, accent) {
      await page.waitForFunction(({ dark, accent }) => {
        const root = document.documentElement;
        return root.dataset.theme === (dark ? 'dark' : 'light') &&
          getComputedStyle(root).getPropertyValue('--accent').trim().toLowerCase() === accent;
      }, { dark, accent });
    },
    async scenes(updated) {
      await this.select('Scenes');
      if (pinned) {
        await page.getByRole('button', { name: `Launch scene ${updated ? 2 : 1} — queued, hold to cancel`, exact: true }).waitFor();
        await page.getByRole('button', { name: `Launch scene ${updated ? 1 : 2}`, exact: true }).waitFor();
        await page.getByRole('button', { name: `${track} · scene 1: ${updated ? 'playing' : 'queued, hold to cancel'}`, exact: true }).waitFor();
        await page.getByRole('button', { name: `${alternate} · scene 2: ${updated ? 'queued, hold to cancel' : 'stopped'}`, exact: true }).waitFor();
        for (const number of [1, 2]) {
          await page.locator('button.scene').filter({ hasText: new RegExp(`^Scene ${number}$`) }).waitFor();
        }
      } else {
        for (const number of [1, 2]) {
          const scene = page.getByRole('button', { name: `Scene ${number}`, exact: true });
          await scene.waitFor();
          check(await scene.getAttribute('aria-pressed') === String(number === (updated ? 2 : 1)));
        }
        await page.getByRole('button', { name: `${track} · ${updated ? 'Playing' : 'Queued'}`, exact: true }).waitFor();
        await page.getByRole('button', { name: `${alternate} · ${updated ? 'Queued' : 'Ready'}`, exact: true }).waitFor();
      }
    },
    async macro(name, percent) {
      const slider = page.getByRole('slider', { name, exact: true });
      await slider.waitFor();
      if (pinned) {
        await until(async () => await slider.getAttribute('aria-valuenow') === String(percent));
        await slider.getByText(`${percent}%`, { exact: true }).waitFor();
      } else {
        await until(async () => Number(await slider.inputValue()) === percent / 100);
        const row = page.locator('.macro-row').filter({ has: slider });
        await row.locator('output').filter({ hasText: new RegExp(`^${percent}%$`) }).waitFor();
      }
    },
    async volumeHeld(held) {
      const label = page.locator(pinned ? '.mixer .strips .held' : '[data-mix] .held');
      await label.filter({ hasText: /.+ has it$/ }).waitFor({ state: held ? 'visible' : 'hidden' });
    },
    async modulation() {
      await this.select('CC');
      const slider = page.getByRole('slider', { name: 'Modulation', exact: true });
      await slider.scrollIntoViewIfNeeded();
      const box = await slider.boundingBox();
      check(box);
      await page.touchscreen.tap(box.x + box.width / 2, box.y + box.height / 3);
      return until(async () => Number(await slider.inputValue()));
    },
    async assignArticulation() {
      await this.select('Articulations');
      const choice = page.getByRole('button', { name: 'Pizzicato', exact: true });
      await choice.click();
      await until(async () => await choice.getAttribute('aria-pressed') === 'true');
    },
    async setXy() {
      await this.select('XY');
      const pad = page.getByLabel('XY pad', { exact: true });
      if (pinned) await until(async () => await pad.getAttribute('aria-valuenow') === '23');
      await page.getByRole('button', { name: 'Hold', exact: true }).click();
      await pad.scrollIntoViewIfNeeded();
      const box = await pad.boundingBox();
      check(box);
      await page.touchscreen.tap(box.x + box.width * 0.68, box.y + box.height * 0.24);
    },
    async deferMixer(defer) {
      await page.evaluate(defer => {
        document.documentElement.toggleAttribute('data-fixture-hold-mix', defer);
        if (!defer) window.dispatchEvent(new Event('fixture-resume-mix'));
      }, defer);
    },
    async mixerValue(kind) {
      return Number(await mixerFader(kind).inputValue());
    },
    mixerEnabled: kind => mixerFader(kind).isEnabled(),
    async dragVolume(kind = 'vol', position = 0.36) {
      const fader = mixerFader(kind);
      await fader.scrollIntoViewIfNeeded();
      const box = await fader.boundingBox();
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
      await move('touchMove', position);
      return offset => move('touchMove', offset);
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
    async rotate(landscape) {
      await page.setViewportSize(landscape
        ? { width: 844, height: 390 } : { width: 390, height: 844 });
      if (!pinned) await until(async () => await keys.count() === (landscape ? 32 : 30));
    },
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
    async retryAfterInterrupt(reload = false, whileReconnecting) {
      const before = welcomes;
      const hellos = sent.filter(type => type === 'hello').length;
      if (reload) await page.reload();
      else await page.evaluate(() => window.dispatchEvent(new Event('fixture-interrupt')));
      if (whileReconnecting) await whileReconnecting();
      await until(() => welcomes > before);
      check(welcomes === before + 1 && sent.filter(type => type === 'hello').length === hellos + 1);
      check(sent.filter(type => type === 'pair').length === 1);
    },
    async expectKicked() {
      await page.getByText('Disconnected by the host', { exact: true }).waitFor();
      check(!await page.locator('#rejoin').isVisible());
      check(await page.locator('#pair-form').isVisible());
      check(await page.evaluate(() => sessionStorage.getItem('ndms-remote-pairing') === null));
      const before = sockets;
      await page.reload();
      await page.getByText('Awaiting pairing', { exact: true }).waitFor();
      check(sockets === before && await page.locator('#pair-form').isVisible());
    },
    close: () => context.close(),
  };
}

async function checkConflictingPan(first, second, server) {
  check(await first.mixerValue('pan') === 0 && await second.mixerValue('pan') === 0);
  await second.deferMixer(true);
  await first.dragVolume('pan', 0.25);
  const winner = await first.mixerValue('pan');
  check(winner < 0);
  await until(async () => (await server.level()).previews === 1);
  const moveSecond = await second.dragVolume('pan', 0.82);
  check(await second.mixerValue('pan') > 0);
  await second.deferMixer(false);
  await until(async () => await second.mixerValue('pan') === winner);
  check(!await second.mixerEnabled('pan') && await second.mixerEnabled('vol'));
  await first.up();
  await until(async () => {
    const level = await server.level();
    return level.pan === winner && level.canUndo && !level.previews && await second.mixerEnabled('pan');
  });
  await moveSecond(0.95);
  await second.up();
  check(await first.mixerValue('pan') === winner && await second.mixerValue('pan') === winner);
  const restored = await server.undo();
  check(restored.pan === 0 && !restored.canUndo && !restored.previews);
  await until(async () => await first.mixerValue('pan') === 0 && await second.mixerValue('pan') === 0);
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
    const expect = async (action, connection, mark, target) => {
      const row = await until(() => actions().slice(mark)
        .find(event => event.action === action && event.connection === connection));
      if (target !== undefined) check(row.track === target);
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
      stage = `${kind}: both XY axes share one local undo`;
      await first.setXy();
      const xy = await until(async () => {
        const level = await server.level();
        return level.canUndo && level.xy;
      });
      check(Math.abs(xy[0] - 0.68) < 0.02 && Math.abs(xy[1] - 0.76) < 0.02);
      const reset = await server.undo();
      check(!reset.canUndo && reset.xy[0] === 0.23 && reset.xy[1] === 0.37);
      stage = `${kind}: modulation reaches the selected track`;
      const ccStart = server.records.length;
      const amount = await first.modulation();
      const cc = await until(() => server.records.slice(ccStart).find(row => row.type === 'cc'));
      check(cc.cc === 1 && cc.channel === 1 && cc.track === 0 && cc.connection === a && cc.value === amount);
      check(!(await server.level()).canUndo);
      stage = `${kind}: one articulation edit affects only the two selected notes`;
      await first.assignArticulation();
      const assigned = await server.level();
      check(assigned.canUndo && JSON.stringify(assigned.art) === '[2,2,1]');
      const cleared = await server.undo();
      check(!cleared.canUndo && JSON.stringify(cleared.art) === '[1,null,1]');
      await first.select('Mixer');
      await server.owner('grant', b);
      await until(() => second.policies.at(-1) === 'control');
      await second.select('Mixer');
      if (!pinned) {
        stage = `${kind}: conflicting pan drags converge on both phones`;
        await checkConflictingPan(first, second, server);
        console.log('PASS embedded NDMS: conflicting pan drags converge on both phones with one Undo');
      }
      stage = `${kind}: revoke access while a fader is held`;
      await second.dragVolume();
      await until(async () => (await server.level()).previews === 1);
      await first.volumeHeld(true);
      await second.volumeHeld(false);
      await server.owner('restrict', b);
      await until(() => second.policies.at(-1) === 'play');
      await second.up();
      await first.volumeHeld(false);
      await first.select('Keys');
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
      const releaseHeld = async () => {
        check(await expect('off', a, mark) === firstHeld);
        check(!actions().slice(mark).some(event => event.action === 'off' && event.connection === b));
        await second.up();
        check(await expect('off', b, mark) === secondHeld);
        await first.up();
        check(actions().slice(mark).length === 4);
      };
      if (pinned) {
        await server.owner('drop', a);
        await releaseHeld();
        stage = `${kind}: reconnect with prior approval after a host kick`;
        await first.rejoin();
      } else {
        await first.retryAfterInterrupt(false, releaseHeld);
      }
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

      const noteOnTrack = async (connection, target) => {
        const from = server.actionCount();
        await first.down();
        const played = await expect('on', connection, from, target);
        await first.up();
        check(await expect('off', connection, from, target) === played);
        check(actions().slice(from).map(event => event.action).join(',') === 'on,off');
      };
      stage = `${kind}: follow host selection and route notes to it`;
      await first.followHost();
      await first.selectedTrack(track, true);
      await server.selectHostTrack(true);
      await first.selectedTrack(alternate, true);
      await noteOnTrack(rebound.connection, 1);

      stage = `${kind}: manually select the other track and verify note routing`;
      await first.selectTrack(track);
      await first.selectedTrack(track, false);
      await noteOnTrack(rebound.connection, 0);
      await first.selectTrack(alternate);
      await first.selectedTrack(alternate, false);
      await server.selectHostTrack(false);
      await noteOnTrack(rebound.connection, 1);

      stage = `${kind}: original theme and scenes before the interruption`;
      await first.theme(true, '#ffb775');
      stage = `${kind}: queued scenes before the interruption`;
      await first.scenes(false);
      stage = `${kind}: distinct macro values before the interruption`;
      await first.select('Macros');
      await first.macro('Alternate tone', 61);
      await first.selectTrack(track);
      await first.macro('Primary tone', 23);
      await first.selectTrack(alternate);
      await first.macro('Alternate tone', 61);

      stage = `${kind}: automatic retry after a transient socket interruption`;
      const policyCount = first.policies.length;
      await server.owner('refresh-on-drop', rebound.connection);
      await first.retryAfterInterrupt();
      check(server.records.some(record => record.type === 'presentation-refreshed'));
      await until(() => first.policies.length > policyCount && first.policies.at(-1) === 'play');
      const restoredPeer = await server.clients();
      check(restoredPeer.total === 2 && restoredPeer.clients.length === 2);
      const rejoined = restoredPeer.clients.find(client => client.connection !== b);
      check(rejoined.connection !== rebound.connection && !rejoined.control);

      stage = `${kind}: restored track, follow preference and refreshed macro after retry`;
      await first.selectedTrack(alternate, false);
      await first.macro('Alternate tone', 73);
      stage = `${kind}: refreshed light theme and scene labels and state after retry`;
      await first.theme(false, '#2457ba');
      stage = `${kind}: refreshed scenes on reconnect`;
      await first.scenes(true);
      stage = `${kind}: restored play-only controls and note target after retry`;
      await first.select('Keys');
      await first.blocked('play');
      check(first.sent.filter(type => type === 'play').length === playPackets);
      await noteOnTrack(rejoined.connection, 1);

      stage = `${kind}: reload the second tab and check the host grant`;
      await server.owner('grant', b);
      await until(() => second.policies.at(-1) === 'control');
      const subscriptions = second.policies.length;
      await second.retryAfterInterrupt(true);
      await until(() => second.policies.length > subscriptions && second.policies.at(-1) === 'control');
      const afterReload = (await server.clients()).clients;
      check(afterReload.length === 2);
      check(afterReload.some(peer => peer.connection === rejoined.connection && !peer.control));
      const secondRebound = afterReload.find(peer => peer.connection !== b && peer.control);
      check(secondRebound);
      if (!pinned) {
        stage = `${kind}: host kick clears browser authorization`;
        await server.owner('drop', secondRebound.connection);
        await second.expectKicked();
        const remaining = (await server.clients()).clients;
        check(remaining.length === 1 && remaining[0].connection === rejoined.connection);
      }
      check(!first.fault() && !second.fault());
      const reconnect = pinned ? 'manual return after host kick' : 'transient reconnect and host kick clears authorization';
      const release = pinned ? 'visibility release' : 'panic packet';
      console.log(`PASS ${kind}: pair, note on/off, ${release}, owner permissions, mixer and XY undo, MIDI CC, selected articulation and undo, peer touch and revoke, shared transport, rotation and touch cancellation, peer-isolated disconnect, ${reconnect}, same-tab reload, track selection and follow, automatic reconnect with refreshed theme, scenes and macros`);
      console.log(`UNSUPPORTED ${kind}: custom scene titles are absent from the pinned session packet; numbered scene labels were checked`);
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
