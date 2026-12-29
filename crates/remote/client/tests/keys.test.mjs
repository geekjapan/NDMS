// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { runInNewContext } from 'node:vm';

const client = ['theme.js', 'client.js'].map(file => readFileSync(new URL(`../${file}`, import.meta.url), 'utf8')).join('\n');

class Events {
  listeners = new Map();

  addEventListener(type, listener) {
    const listeners = this.listeners.get(type) ?? [];
    listeners.push(listener);
    this.listeners.set(type, listeners);
  }

  removeEventListener(type, listener) {
    this.listeners.set(type, (this.listeners.get(type) ?? []).filter(candidate => candidate !== listener));
  }

  emit(type, event = {}) {
    event.currentTarget = this;
    return [...(this.listeners.get(type) ?? [])].map(listener => listener(event));
  }
}

class Element extends Events {
  children = [];
  dataset = {};
  attributes = new Map();
  className = '';
  disabled = false;
  style = { setProperty() {}, removeProperty() {} };
  classList = {
    contains: name => this.className.split(' ').includes(name),
    add: (...names) => {
      this.className = [...new Set([...this.className.split(' '), ...names])].join(' ').trim();
    },
    toggle: (name, on) => {
      if (on) this.classList.add(name);
      else this.className = this.className.split(' ').filter(word => word !== name).join(' ');
    },
  };

  constructor(tag) {
    super();
    this.tag = tag;
  }

  get isConnected() { return Boolean(this.parent); }

  setAttribute(name, value) { this.attributes.set(name, value); }
  getAttribute(name) { return this.attributes.get(name); }

  append(...children) {
    for (const child of children) child.parent = this;
    this.children.push(...children);
  }

  replaceChildren(...children) {
    for (const child of this.children) child.parent = null;
    this.children = [];
    this.append(...children);
  }

  contains(element) {
    return element === this || this.children.some(child => child.contains(element));
  }

  matches(selector) {
    return selector.split(', ').some(part => {
      if (part.startsWith('.')) return this.classList.contains(part.slice(1));
      if (part.startsWith('[data-')) {
        const key = part.slice(6, -1).replace(/-([a-z])/g, (_, c) => c.toUpperCase());
        return Object.hasOwn(this.dataset, key);
      }
      if (part === 'button[type="submit"]') return this.tag === 'button' && this.type === 'submit';
      return this.tag === part;
    });
  }

  closest(selector) {
    return this.matches(selector) ? this : this.parent?.closest(selector);
  }

  querySelectorAll(selector) {
    return this.children.flatMap(child => [
      ...(child.matches(selector) ? [child] : []), ...child.querySelectorAll(selector),
    ]);
  }

  querySelector(selector) { return this.querySelectorAll(selector)[0]; }
  setPointerCapture() {}
  getBoundingClientRect() { return { top: 10, height: 80, width: 40 }; }
}

function harness({ secure = false, orientation } = {}) {
  const window = Object.assign(new Events(), {
    innerWidth: 375, innerHeight: 812, isSecureContext: secure,
    DeviceOrientationEvent: orientation, screen: { orientation: { angle: 0 } },
  });
  const document = Object.assign(new Events(), { activeElement: null });
  const elements = new Map();
  document.getElementById = id => {
    if (!elements.has(id)) elements.set(id, new Element(id));
    return elements.get(id);
  };
  document.documentElement = new Element('html');
  const find = document.getElementById;
  const make = tag => new Element(tag);
  document.createElement = make;
  const submit = make('button');
  submit.type = 'submit';
  find('pair-form').append(submit);
  const buttons = ['Keys', 'Pads', 'XY'].map(screen => {
    const element = make('button');
    element.dataset.screen = screen;
    return element;
  });
  const play = make('button');
  play.dataset.transport = 'play';
  document.querySelector = () => null;
  document.querySelectorAll = selector => selector === '#tabs button' ? buttons : [play];

  const sent = [];
  let socket;
  class Socket extends Events {
    static OPEN = 1;
    readyState = Socket.OPEN;

    constructor() {
      super();
      socket = this;
    }

    send(data) { sent.push(JSON.parse(data)); }
    close() { this.readyState = 3; }
  }

  const frames = new Map();
  const timers = new Map();
  let id = 0;
  let now = 0;
  const advance = (to, stalled = false) => {
    if (stalled) now = to;
    for (;;) {
      const [next] = [...timers].filter(([, timer]) => timer.due <= to)
        .sort((a, b) => a[1].due - b[1].due);
      if (!next) break;
      const [id, { due, callback }] = next;
      timers.delete(id);
      now = Math.max(now, due);
      callback();
    }
    now = to;
  };
  const storage = new Map();
  const store = {
    getItem: key => storage.get(key),
    setItem: (key, value) => storage.set(key, value),
    removeItem: key => storage.delete(key),
  };
  runInNewContext(client, {
    window, document, WebSocket: Socket, URL, URLSearchParams, performance: { now: () => now },
    navigator: {}, history: { replaceState() {} },
    getComputedStyle: () => ({ getPropertyValue: () => '#17181a' }),
    location: new URL('http://synthetic.invalid/#p=1234'),
    Option: function (label, value) { return Object.assign(make('option'), { textContent: label, value }); },
    localStorage: store, sessionStorage: store, matchMedia: () => new Events(),
    requestAnimationFrame: callback => { frames.set(++id, callback); return id; },
    cancelAnimationFrame: id => frames.delete(id),
    setTimeout(callback, delay) {
      timers.set(++id, { due: now + delay, callback });
      return id;
    },
    clearTimeout: id => timers.delete(id), setInterval: () => 0, clearInterval() {},
  });
  const project = {
    t: 'proj', host: 'Synthetic', g: 7, rev: 1, access: 'play', you: 5,
    key: { root: 6, minor: true },
    tracks: [{ id: 5, name: 'Synth', kind: 'inst', mpe: true, color: '#123456' }],
  };
  const receive = payload => socket.emit('message', { data: JSON.stringify(payload) });
  socket.emit('open');
  receive({ t: 'welcome', conn: 1, host: 'Synthetic' });
  receive(project);

  const surface = find('surface');
  const controls = () => surface.querySelectorAll('button');
  const note = pitch => controls().find(element => Number(element.dataset.pitch) === pitch);
  const chord = index => surface.querySelectorAll('.keys-chord')[index];
  const button = text => controls().find(element => element.textContent === text);
  const chooser = surface.querySelector('select');
  const click = text => button(text).emit('click');
  const pointer = (type, pointerId, target, extra) => {
    document.elementFromPoint = () => target;
    const event = {
      target, pointerId, button: 0, clientX: 10, clientY: 30, pressure: 0.5,
      preventDefault() {}, ...extra,
    };
    if (type === 'pointercancel' || type === 'pointerup') window.emit(type, event);
    else (surface.querySelector('.keys-play') ?? target).emit(type, event);
  };
  return {
    surface, window, document, play, note, chord, chooser, click, button, pointer,
    receive, project, advance, close: () => socket.emit('close'),
    tab: name => buttons.find(tab => tab.dataset.screen === name).emit('click'),
    packets: t => sent.splice(0).filter(packet => packet.t === t),
    frame: () => {
      for (const [id, callback] of frames) {
        frames.delete(id);
        callback();
      }
    },
    messages: () => sent.splice(0).filter(({ t }) => ['on', 'off', 'x'].includes(t)),
  };
}

const on = p => ({ t: 'on', p, v: 0.85, g: 7 });
const off = p => ({ t: 'off', p, g: 7 });
const expression = (p, d, v) => ({ t: 'x', p, d, v, g: 7 });

test('Keys follows project key and dimensions, and releases only the last finger during a slide', () => {
  const h = harness();
  assert.equal(h.chooser.children[0].textContent, 'Project · F♯ minor');
  assert.equal(h.surface.querySelectorAll('[data-pitch]').length, 30);
  assert.equal(h.note(54).textContent, 'F♯3');
  h.receive({ t: 'lit', g: 7, id: 5, n: [54] });
  assert.equal(h.note(54).classList.contains('lit'), true);
  assert.equal(h.play.disabled, true);

  h.click('Keyboard');
  assert.equal(h.surface.querySelectorAll('.keys-white').length, 8);
  assert.equal(h.surface.querySelectorAll('.keys-black').length, 5);
  h.pointer('pointerdown', 1, h.note(48));
  h.pointer('pointerdown', 2, h.note(48));
  h.pointer('pointermove', 1, h.note(50));
  assert.deepEqual(h.messages(), [on(48), on(50)]);
  assert.equal(h.note(48).classList.contains('held'), true);
  h.pointer('pointercancel', 2, h.note(48));
  h.pointer('pointermove', 1, null);
  assert.deepEqual(h.messages(), [off(48), off(50)]);
  h.pointer('pointermove', 1, h.note(51));
  h.pointer('lostpointercapture', 1, h.note(51));
  h.pointer('pointerup', 1, h.note(51));
  assert.deepEqual(h.messages(), [on(51), off(51)]);

  h.pointer('pointerdown', 3, h.note(48));
  h.receive({ ...h.project, rev: 2 });
  assert.deepEqual(h.messages(), [on(48)]);
  Object.assign(h.window, { innerWidth: 812, innerHeight: 375 });
  h.window.emit('resize');
  h.pointer('pointermove', 3, h.note(50));
  assert.equal(h.surface.querySelectorAll('.keys-white').length, 11);
  assert.deepEqual(h.messages(), [off(48)]);
  h.note(48).emit('keydown', { code: 'Space', preventDefault() {} });
  h.note(48).emit('keydown', { code: 'Space', repeat: true, preventDefault() {} });
  h.window.emit('keyup', { code: 'Space' });
  assert.deepEqual(h.messages(), [on(48), off(48)]);
});

test('phone key overrides display and chord tones stay held across overlapping grips', () => {
  const h = harness();
  h.chooser.value = '0';
  h.chooser.emit('change');
  h.click('Chords');
  assert.equal(h.chord(0).children[1].textContent, 'C');
  assert.equal(h.chord(2).children[1].textContent, 'Em');
  assert.equal(h.button('Expressive'), undefined);
  h.pointer('pointerdown', 1, h.chord(0));
  h.pointer('pointerdown', 2, h.chord(2));
  h.pointer('pointerup', 1, h.chord(0));
  assert.deepEqual(h.messages(), [on(48), on(52), on(55), on(59), off(48)]);
  assert.equal(h.chord(0).classList.contains('held'), false);
  assert.equal(h.chord(2).classList.contains('held'), true);
  h.receive({ t: 'lit', g: 7, id: 5, n: [52, 55, 59] });
  assert.equal(h.chord(2).classList.contains('lit'), true);
  h.window.emit('blur');
  h.pointer('pointercancel', 2, h.chord(2));
  assert.deepEqual(h.messages(), [off(52), off(55), off(59)]);
});

test('Keys keeps a phone override sounding until the effective key changes', () => {
  const h = harness();
  h.chooser.value = '0';
  h.chooser.emit('change');
  const held = h.note(48);
  h.pointer('pointerdown', 1, held);
  assert.deepEqual(h.messages(), [on(48)]);
  const project = { ...h.project, rev: 2, key: { root: 2, minor: false } };
  h.receive(project);
  h.receive({ ...project, access: 'control' });
  assert.deepEqual(h.messages(), []);
  assert.equal(h.note(48), held);
  const chooser = h.surface.querySelector('select');
  assert.equal(chooser.children[0].textContent, 'Project · D major');
  chooser.value = '';
  chooser.emit('change');
  assert.deepEqual(h.messages(), [off(48)]);
  assert.equal(h.note(50).textContent, 'D3');
  h.pointer('pointerup', 1, held);
  assert.deepEqual(h.messages(), []);
});

test('MPE keeps the struck pitch, coalesces expression, and discards canceled or stale expression', () => {
  const h = harness();
  h.click('Keyboard');
  h.click('Expressive');
  h.pointer('pointerdown', 1, h.note(48));
  h.frame();
  assert.deepEqual(h.messages(), [on(48), expression(48, 2, 0.75)]);
  h.pointer('pointermove', 1, h.note(50), { clientX: 12 });
  h.frame();
  assert.deepEqual(h.messages(), [expression(48, 0, 0), expression(48, 2, 0.75)]);
  h.pointer('pointermove', 1, h.note(50), { clientX: 40, clientY: 46, pressure: 0.6 });
  h.pointer('pointermove', 1, h.note(50), { clientX: 50, clientY: 50, pressure: 0.7 });
  h.frame();
  assert.deepEqual(h.messages(), [expression(48, 0, 1.714), expression(48, 2, 0.5), expression(48, 1, 0.7)]);
  h.pointer('pointermove', 1, null, { clientX: 3000, clientY: 500 });
  h.frame();
  assert.deepEqual(h.messages(), [expression(48, 0, 24), expression(48, 2, 0), expression(48, 1, 0.5)]);
  h.pointer('pointermove', 1, h.note(50), { pressure: 0.8 });
  h.pointer('pointercancel', 1, h.note(50));
  h.frame();
  assert.deepEqual(h.messages(), [off(48)]);

  h.pointer('pointerdown', 2, h.note(50), { pressure: 0.4 });
  h.frame();
  assert.deepEqual(h.messages(), [on(50), expression(50, 2, 0.75), expression(50, 1, 0.4)]);
  h.receive({ ...h.project, tracks: [{ ...h.project.tracks[0], mpe: false }] });
  assert.equal(h.button('Expressive'), undefined);
  assert.deepEqual(h.messages(), [off(50)]);
  h.pointer('pointerdown', 3, h.note(48));
  h.receive({ ...h.project, g: 8 });
  h.pointer('pointermove', 3, h.note(50));
  h.frame();
  assert.deepEqual(h.messages(), [on(48)]);
  h.pointer('pointerdown', 4, h.note(48));
  h.close();
  h.frame();
  assert.deepEqual(h.messages(), [{ ...on(48), g: 8 }]);
  assert.equal(h.note(48).classList.contains('held'), false);
});

test('Changing pad bank or layout releases each note once and cancels rolls and queued bends', () => {
  const h = harness();
  h.tab('Pads');
  h.click('Full velocity');
  h.click('Repeat');
  const pad = h.note(48);
  h.pointer('pointerdown', 1, pad);
  h.pointer('pointerdown', 2, pad);
  h.pointer('pointerdown', 3, h.note(37));
  h.pointer('pointermove', 1, pad, { clientX: 50 });
  const hit = p => ({ ...on(p), v: 1 });
  assert.deepEqual(h.messages(), [hit(48), off(48), hit(48), hit(37)]);
  h.click('C2');
  assert.deepEqual(h.messages(), []);
  h.click('C3');
  h.pointer('pointerup', 1, pad);
  h.pointer('pointercancel', 2, pad);
  h.frame();
  h.advance(500);
  assert.deepEqual(h.messages(), [off(48), off(37)]);
  assert.equal(h.note(37), undefined);
  assert.equal(h.note(48).classList.contains('held'), false);
  h.pointer('pointerdown', 4, h.note(48));
  h.window.innerWidth = 812;
  h.window.emit('resize');
  h.advance(1000);
  assert.deepEqual(h.messages(), [hit(48), off(48)]);
  assert.ok(h.note(79));
});

test('Pads repeat on the new grid after a slide, keep one roll per note, and release on final cancellation', () => {
  const h = harness();
  h.tab('Pads');
  h.receive({ t: 'tp', g: 7, bpm: 120 });
  const pad = h.note(36);
  const strike = { t: 'on', p: 36, v: .9, g: 7 };
  h.click('Repeat');
  h.pointer('pointerdown', 1, pad);
  assert.deepEqual(h.messages(), [strike]);
  h.advance(100);
  h.pointer('pointerdown', 2, pad);
  assert.deepEqual(h.messages(), [off(36), strike]);
  h.advance(125);
  assert.deepEqual(h.messages(), [off(36), strike]);
  h.advance(140);
  h.pointer('pointermove', 1, pad, { clientX: 50, clientY: -10 });
  assert.match(pad.querySelector('.pad-roll').textContent, /1\/16T · \+1\.0 st/);
  assert.deepEqual(h.messages(), []);
  h.frame();
  assert.deepEqual(h.messages(), [expression(36, 0, 1)]);
  h.advance(208);
  assert.deepEqual(h.messages(), []);
  h.advance(209);
  assert.deepEqual(h.messages(), [off(36), strike, expression(36, 0, 1)]);
  h.pointer('pointerup', 1, pad);
  h.advance(800, true);
  assert.deepEqual(h.messages(), [off(36), strike, expression(36, 0, 1)]);
  h.pointer('pointercancel', 2, pad);
  assert.equal(pad.querySelector('.pad-roll').textContent, '');
  h.advance(1000);
  assert.deepEqual(h.messages(), [off(36)]);
});

test('Pad repeat stops on disable, project changes, visibility loss and disconnect', () => {
  const h = harness();
  h.tab('Pads');
  const pad = h.note(36);
  h.click('Repeat');
  h.pointer('pointerdown', 1, pad);
  assert.equal(h.messages()[0].t, 'on');
  h.click('Repeat');
  h.advance(500);
  assert.deepEqual(h.messages(), []);
  h.pointer('pointerup', 1, pad);
  assert.deepEqual(h.messages(), [off(36)]);

  h.click('Repeat');
  h.pointer('pointerdown', 2, pad);
  h.messages();
  h.document.hidden = true;
  h.document.emit('visibilitychange');
  h.document.hidden = false;
  h.advance(1000);
  assert.deepEqual(h.messages(), [off(36)]);

  h.pointer('pointerdown', 3, pad);
  h.messages();
  h.receive({ ...h.project, g: 8 });
  h.advance(1500);
  assert.deepEqual(h.messages(), []);

  h.pointer('pointerdown', 4, h.note(36));
  h.messages();
  h.close();
  h.advance(2000);
  assert.deepEqual(h.messages(), []);
});

const xyState = {
  t: 'xy', id: 5, ok: true, g: 7, x: { n: 'Cutoff', v: .35 }, y: { n: 'Resonance', v: .45 },
};

test('Tilt starts only after an explicit permission grant, tracks rotated axes, and stops with one commit', async () => {
  let asked = 0;
  const h = harness({ secure: true, orientation: { requestPermission: () => {
    asked++;
    return Promise.resolve('granted');
  } } });
  h.tab('XY');
  h.receive(xyState);
  assert.equal(h.button('Tilt').disabled, true);
  h.receive({ ...h.project, access: 'control' });
  h.receive(xyState);
  h.window.emit('deviceorientation', { beta: 5, gamma: 5 });
  assert.equal(asked, 0);
  assert.deepEqual(h.packets('xy'), []);
  await Promise.all(h.button('Tilt').emit('click'));
  assert.equal(asked, 1);
  assert.equal(h.button('Tilt').getAttribute('aria-pressed'), 'true');
  h.window.emit('deviceorientation', { beta: null, gamma: 5 });
  assert.deepEqual(h.packets('xy'), []);
  h.window.emit('deviceorientation', { beta: 10, gamma: 10 });
  h.advance(35);
  h.window.emit('deviceorientation', { beta: 20, gamma: 40 });
  assert.deepEqual(h.packets('xy'), [
    { t: 'xy', v: .5, v2: .5, ph: 1, s: 'tilt', i: 0, g: 7 },
    { t: 'xy', v: 1, v2: .3, ph: 0, s: 'tilt', i: 0, g: 7 },
  ]);

  h.window.screen.orientation.angle = 90;
  h.window.emit('deviceorientation', { beta: 10, gamma: 10 });
  h.advance(70);
  h.window.emit('deviceorientation', { beta: -20, gamma: 35 });
  assert.deepEqual(h.packets('xy'), [
    { t: 'xy', v: 0, v2: 1, ph: 0, s: 'tilt', i: 0, g: 7 },
  ]);
  await Promise.all(h.button('Tilt').emit('click'));
  h.advance(100);
  h.window.emit('deviceorientation', { beta: 0, gamma: 0 });
  assert.deepEqual(h.packets('xy'), [
    { t: 'xy', v: 0, v2: 1, ph: 2, s: 'tilt', i: 0, g: 7 },
  ]);
  assert.equal(h.button('Tilt').getAttribute('aria-pressed'), 'false');
});

test('Insecure or denied sensors and a permission grant after screen departure send nothing', async () => {
  for (const secure of [false, true]) {
    let resolve;
    let asked = 0;
    const h = harness({ secure, orientation: { requestPermission() {
      asked++;
      return new Promise(settle => { resolve = settle; });
    } } });
    h.receive({ ...h.project, access: 'control' });
    h.tab('XY');
    h.receive(xyState);
    const button = h.button('Tilt');
    assert.equal(button.disabled, !secure);
    const pending = button.emit('click');
    if (secure) resolve('denied');
    await Promise.all(pending);
    assert.equal(asked, secure ? 1 : 0);
    if (secure) {
      const later = button.emit('click');
      h.tab('Pads');
      resolve('granted');
      await Promise.all(later);
    }
    h.window.emit('deviceorientation', { beta: 0, gamma: 0 });
    assert.deepEqual(h.packets('xy'), []);
  }
});

test('F0772 Learn works without a default XY pair and waits for intentional tilt on one axis', async () => {
  let permissions = 0;
  const h = harness({ secure: true, orientation: { requestPermission: () => {
    permissions++;
    return Promise.resolve('granted');
  } } });
  h.tab('XY');
  h.receive({ ...h.project, access: 'control' });
  h.receive({ ...xyState, ok: false, x: {}, y: {} });
  assert.equal(h.button('Tilt').disabled, true);
  h.receive({ t: 'learn', g: 7, on: true, pend: 'Master volume' });
  assert.equal(h.button('Tilt').disabled, false);
  assert.equal(permissions, 0);
  await Promise.all(h.button('Tilt').emit('click'));
  assert.equal(permissions, 1);
  h.window.emit('deviceorientation', { beta: 10, gamma: 10 });
  h.advance(50);
  h.window.emit('deviceorientation', { beta: 10.2, gamma: 10.1 });
  assert.deepEqual(h.packets('xy'), []);
  h.advance(50);
  h.window.emit('deviceorientation', { beta: 20, gamma: 10 });
  assert.deepEqual(h.packets('xy'), [
    { t: 'xy', v: .5, v2: .3, ph: 1, s: 'tilt', i: 2, g: 7 },
  ]);
  h.receive({ t: 'learn', g: 7, on: false });
  h.receive({ ...xyState, ok: false, auto: true, x: {}, y: { tilt: 'Master volume' } });
  assert.equal(h.button('Tilt').getAttribute('aria-pressed'), 'false');
  assert.equal(h.button('Tilt').disabled, false);
  h.advance(50);
  h.window.emit('deviceorientation', { beta: 20, gamma: 25 });
  assert.deepEqual(h.packets('xy'), []);
  h.receive({ ...h.project, access: 'play' });
  h.receive({ t: 'learn', g: 7, on: true, pend: 'Gain' });
  assert.equal(h.button('Tilt').disabled, true);
});
