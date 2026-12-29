// SPDX-License-Identifier: AGPL-3.0-only
// Run through cargo test -p ndms-desktop remote_chromium -- --ignored.
// The parent provides a fresh loopback port and one-use pairing code via stdin.
const assert = require('node:assert/strict');
const { createInterface } = require('node:readline');
const { chromium } = require(process.env.PLAYWRIGHT_MODULE ?? 'playwright');

const lines = createInterface({ input: process.stdin });
const messages = lines[Symbol.asyncIterator]();
async function step(name) {
  process.stdout.write(name + '\n');
  assert.equal((await messages.next()).value, 'ok');
}

async function exercise(browser) {
  const { scenario, host, port, code } = JSON.parse((await messages.next()).value);
  const origin = 'http://127.0.0.1:' + port;
  const options = {
    viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true,
    serviceWorkers: 'block',
  };
  async function localContext() {
    const context = await browser.newContext(options);
    await context.route('**/*', route => new URL(route.request().url()).origin === origin
      ? route.continue() : route.abort());
    return context;
  }
  const context = await localContext();
  const errors = [];
  const page = await context.newPage();
  page.setDefaultTimeout(5000);
  page.on('pageerror', error => errors.push(error.message));
  const socket = page.waitForEvent('websocket');
  await page.goto(origin + '/#p=' + code);
  const ws = await socket;
  assert.equal(new URL(ws.url()).host, new URL(origin).host);
  await page.locator('#workspace').waitFor();
  assert.equal(await page.locator('#host').textContent(), host);
  assert.equal(new URL(page.url()).hash, '');

  const button = name => page.getByRole('button', { name, exact: true });
  if (scenario === 'rack') {
    await button('Keys').tap();
    await button('Scale').tap();
    const expressive = button('Expressive');
    assert.equal(await expressive.count(), 0);
    await step('add');
    await expressive.tap();
    await button('Keyboard').tap();
    assert.equal(await expressive.getAttribute('aria-pressed'), 'true');
    const key = page.locator('.keys-white').first();
    const box = await key.boundingBox();
    const pitch = Number(await key.getAttribute('data-pitch'));
    const bent = ws.waitForEvent('framesent', { predicate: ({ payload }) => {
      const packet = JSON.parse(payload);
      return packet.t === 'x' && packet.p === pitch && packet.d === 0 && packet.v > 1;
    } });
    await page.mouse.move(box.x + box.width / 2, box.y + box.height * .85);
    await page.mouse.down();
    await page.mouse.move(box.x + box.width * 1.5, box.y + box.height * .7);
    await bent;
    await page.mouse.up();
    await step('undo');
    await expressive.waitFor({ state: 'detached' });
    await step('redo');
    await expressive.waitFor();
    assert.equal(await expressive.getAttribute('aria-pressed'), 'true');
    await button('Chords').tap();
    assert.equal(await expressive.count(), 0);
    assert.deepEqual(errors, []);
    return;
  }
  if (scenario === 'scenes') {
    await button('Scenes').tap();
    const group = page.locator('.scene-group-slot[data-row="128"]');
    const selected = page.locator('[data-slot][data-row="128"]:not(.scene-group-slot)');
    await group.waitFor();
    assert.equal(await page.locator('[data-scene]').count(), 129);
    assert.equal(await group.locator('.clip-name').textContent(), '1 of 128');
    assert.equal(await group.locator('[data-member]').count(), 128);
    assert.equal(await group.isDisabled(), true);
    assert.equal(await selected.getAttribute('aria-current'), 'true');
    await selected.getByText('Tail clip', { exact: true }).waitFor();
    await selected.getByText('1 bar', { exact: true }).waitFor();
    await selected.locator('canvas').waitFor();
    await step('grant');
    await page.locator('.scene-group-slot[data-row="128"]:enabled').waitFor();
    await button('Stop Large group').waitFor();
    for (const [name, length] of [['edit', '2 beats'], ['undo', '1 bar'], ['redo', '2 beats']]) {
      await step(name);
      await selected.getByText(length, { exact: true }).waitFor();
    }
    await page.locator('[data-track-group]').tap();
    const lastScene = page.locator('[data-slot][data-row="128"]');
    await lastScene.nth(129).waitFor();
    assert.equal(await lastScene.count(), 130);
    assert.equal(await lastScene.getByText('Tail clip', { exact: true }).count(), 2);
    assert.deepEqual(errors, []);
    return;
  }
  if (scenario === 'automation') {
    const range = (selector, value) => page.locator(selector).evaluate((input, v) => {
      input.value = String(v);
      input.dispatchEvent(new Event('input', { bubbles: true }));
    }, value);
    const knob = '[data-macro="0"]';
    const tilt = () => button('Tilt').tap();
    const orient = (beta, gamma) => page.evaluate(([beta, gamma]) => {
      window.dispatchEvent(Object.assign(new Event('deviceorientation'), { beta, gamma }));
    }, [beta, gamma]);
    await page.evaluate(() => {
      window.tiltRequests = 0;
      window.DeviceOrientationEvent = { requestPermission() {
        window.tiltRequests++;
        return Promise.resolve('granted');
      } };
    });
    await button('Macros').tap();
    await page.locator(knob + ':disabled').waitFor();
    await step('grant');
    await page.locator(knob + ':enabled').waitFor();
    await step('Gain');
    await page.locator('.macro-status').filter({ hasText: 'Learn · Gain' }).waitFor();
    await range(knob, .1);
    await page.locator('.macro-row').filter({ hasText: 'Gain' }).waitFor();
    await button('XY').tap();
    const help = text => page.locator('.xy-help').filter({ hasText: text }).waitFor();
    await page.locator('[data-xy-axis="0"]:enabled').waitFor();
    await step('Pan');
    await help('Learn · Pan');
    const pad = page.getByRole('img', { name: 'XY pad' });
    await pad.scrollIntoViewIfNeeded();
    const box = await pad.boundingBox();
    await page.mouse.move(box.x + box.width * .25, box.y + box.height * .5);
    await page.mouse.down();
    await page.mouse.move(box.x + box.width * .75, box.y + box.height * .52);
    await page.mouse.up();
    await page.getByRole('slider', { name: 'X · Pan' }).waitFor();
    await step('Master');
    await help('Learn · Master volume');
    assert.equal(await page.evaluate(() => window.tiltRequests), 0);
    await tilt();
    await orient(10, 10);
    await orient(20, 11);
    await page.getByText('Tilt · Master volume', { exact: true }).waitFor();
    assert.equal(await page.evaluate(() => window.tiltRequests), 1);
    await step('write');
    await help('Recording automation');
    await range('[data-xy-axis="0"]', 75);
    await step('pan');
    await tilt();
    await orient(10, 10);
    await orient(20, 25);
    await tilt();
    await step('tilt');
    await button('Macros').tap();
    await page.locator('.macro-status').filter({ hasText: 'Recording automation' }).waitFor();
    await range(knob, .25);
    await step('knob');
    await range(knob, .5);
    await step('return');
    await button('XY').tap();
    await help('Recording automation');
    await range('[data-xy-axis="1"]', 60);
    await step('filter');
    assert.equal(await page.evaluate(() => window.tiltRequests), 2);
    assert.deepEqual(errors, []);
    return;
  }
  if (scenario === 'notes') {
    await step('record');
    for (const [index, screen] of ['Keys', 'Pads'].entries()) {
      if (index) {
        await step('grant');
        await button('XY').tap();
        await page.locator('.xy-help').filter({ hasText: 'Recording automation' }).waitFor();
        await page.locator('[data-xy-axis="1"]').evaluate(input => {
          input.value = '60';
          input.dispatchEvent(new Event('input', { bubbles: true }));
        });
        await step('written');
        const tracks = page.locator('#tracks');
        const id = await tracks.locator('option').nth(1).getAttribute('value');
        const changed = ws.waitForEvent('framereceived', { predicate: ({ payload }) => {
          const packet = JSON.parse(payload);
          return packet.t === 'proj' && packet.you === Number(id);
        } });
        await tracks.selectOption(id);
        await changed;
      }
      await page.locator('[data-screen="' + screen + '"]').tap();
      const note = page.locator('[data-pitch]').first();
      await note.waitFor();
      const pitch = await note.getAttribute('data-pitch');
      const box = await note.boundingBox();
      await page.mouse.move(box.x + box.width / 2, box.y + box.height * 0.8);
      await page.mouse.down();
      await step(index + ' ' + pitch);
      if (index) {
        await page.close();
      } else {
        // An independent browser holds the same pitch on the same track.
        // Closing it releases only its own voice and removes its name.
        process.stdout.write('second\n');
        const secondCode = (await messages.next()).value;
        const second = await localContext();
        const other = await second.newPage();
        other.setDefaultTimeout(5000);
        other.on('pageerror', error => errors.push(error.message));
        const connected = other.waitForEvent('websocket');
        await other.goto(origin + '/#p=' + secondCode);
        const otherSocket = await connected;
        await page.waitForFunction(() => document.querySelector('#tracks option:checked')?.textContent === 'Synthetic A · NDMS Remote');
        await other.waitForFunction(() => document.querySelector('#tracks option:checked')?.textContent === 'Synthetic A · NDMS Remote');
        const options = other.getByLabel('Remote options');
        await options.tap();
        const name = other.getByLabel('Player name');
        await name.fill('Player two');
        await name.blur();
        await options.tap();
        await page.waitForFunction(() => document.querySelector('#tracks option:checked')?.textContent === 'Synthetic A · Player two');
        await other.locator('[data-screen="Keys"]').tap();
        const otherKey = other.locator('[data-pitch="' + pitch + '"]').first();
        await otherKey.waitFor();
        const bounds = await otherKey.boundingBox();
        await other.mouse.move(bounds.x + bounds.width / 2, bounds.y + bounds.height * .8);
        await other.mouse.down();
        await otherSocket.waitForEvent('framereceived', {
          predicate: ({ payload }) => JSON.parse(payload).t === 'pong', timeout: 5000,
        });
        await second.close();
        await page.waitForFunction(() => document.querySelector('#tracks option:checked')?.textContent === 'Synthetic A');
        await step('held ' + pitch);
        await page.mouse.up();
      }
      await step(index + ' 0');
    }
    assert.deepEqual(errors, []);
    return;
  }
  const focus = pattern => page.locator('#controller-focus').filter({ hasText: pattern }).waitFor();
  const value = (selector, expected) => page.waitForFunction(
    ([selector, expected]) => document.querySelector(selector)?.value === expected,
    [selector, expected]);
  await button('Macros').click();
  await focus(/Synthetic A/);
  const next = button('Next track');
  assert.ok(await next.isDisabled());
  await step('grant');
  await page.locator('[aria-label="Next track"]:enabled').waitFor();

  await step('suspend');
  const nav = ws.waitForEvent('framesent', {
    predicate: ({ payload }) => JSON.parse(payload).t === 'nav', timeout: 5000,
  });
  await next.click();
  await nav;
  // Wait for a reply to a ping sent after the attempted navigation.
  let ping;
  ws.on('framesent', ({ payload }) => {
    const frame = JSON.parse(payload);
    if (frame.t === 'ping') ping = frame.c;
  });
  await ws.waitForEvent('framereceived', {
    predicate: ({ payload }) => {
      const frame = JSON.parse(payload);
      return frame.t === 'pong' && frame.c === ping;
    },
    timeout: 5000,
  });
  await step('resume');
  await next.click();
  await focus(/Synthetic B/);
  assert.ok(await next.isDisabled());
  await button('Next device').click();
  await focus(/Synthetic B.*Auto Filter.*1 \/ /);
  await button('Full screen').click();
  await button('Next page').click();
  await page.locator('#macro-fullscreen-title').filter({ hasText: 'Mod' }).waitFor();
  await button('Close').click();
  await focus(/Auto Filter.*2 \/ /);
  await button('Mixer').click();
  await button('Macros').click();
  await value('[aria-label="Macro page"]', '1');

  const attack = '[data-macro="0"]';
  await value(attack, '0.15');
  const knob = page.locator(attack);
  await knob.scrollIntoViewIfNeeded();
  const box = await knob.boundingBox();
  const x = box.x + box.width / 2, y = box.y + box.height / 2;
  const cdp = await context.newCDPSession(page);
  // Moving up by 96 CSS pixels raises the value by 48% of its range.
  const touch = (type, y) => cdp.send('Input.dispatchTouchEvent', {
    type, touchPoints: y === undefined ? [] : [{ x, y, id: 1 }],
  });
  await touch('touchStart', y);
  await touch('touchMove', y - 96);
  await touch('touchEnd');
  await value(attack, '0.63');
  await button('More transport controls').click();
  await page.locator('[data-transport="undo"]:enabled').waitFor();
  await step('edited');
  await button('Undo').click();
  await value(attack, '0.15');
  await step('redo');
  await value(attack, '0.63');
  await step('hardware');
  await focus(/Synthetic A/);
  await page.getByText('No macro controls on this track.').waitFor();
  assert.equal(await page.locator('.macro-steps strong').textContent(), 'Synthetic A');
  assert.deepEqual(errors, []);
}

async function main() {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    args: ['--disable-background-networking', '--disable-component-update', '--disable-sync'],
  });
  try {
    await exercise(browser);
  } finally {
    await browser.close();
  }
}

main().catch(error => {
  console.error(error.stack.replace(/#p=\d+/g, '#p=…'));
  process.exitCode = 1;
}).finally(() => {
  lines.close();
  process.stdin.pause();
});
