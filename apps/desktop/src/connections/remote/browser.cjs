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
  const context = await browser.newContext({
    viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true,
    serviceWorkers: 'block',
  });
  await context.route('**/*', route => new URL(route.request().url()).origin === origin
    ? route.continue() : route.abort());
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
  if (scenario === 'notes') {
    await step('record');
    for (const [index, screen] of ['Keys', 'Pads'].entries()) {
      if (index) {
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
      if (index) await page.close();
      else await page.mouse.up();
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
