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

  emit(type, event = {}) {
    event.currentTarget = this;
    for (const listener of this.listeners.get(type) ?? []) listener(event);
  }
}

class Element extends Events {
  children = [];
  dataset = {};
  attributes = new Map();
  className = '';
  disabled = false;
  style = { setProperty: () => {} };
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
      if (part.startsWith('[data-')) return Object.hasOwn(this.dataset, part.slice(6, -1));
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

function harness() {
  const window = Object.assign(new Events(), { innerWidth: 375, innerHeight: 812 });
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
  const buttons = ['Keys', 'Pads'].map(screen => {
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
  let id = 0;
  const storage = new Map();
  const store = {
    getItem: key => storage.get(key),
    setItem: (key, value) => storage.set(key, value),
    removeItem: key => storage.delete(key),
  };
  runInNewContext(client, {
    window, document, WebSocket: Socket, URL, URLSearchParams, performance,
    navigator: {}, history: { replaceState() {} },
    getComputedStyle: () => ({ getPropertyValue: () => '#17181a' }),
    location: new URL('http://synthetic.invalid/#p=1234'),
    Option: function (label, value) { return Object.assign(make('option'), { textContent: label, value }); },
    localStorage: store, sessionStorage: store, matchMedia: () => new Events(),
    requestAnimationFrame: callback => { frames.set(++id, callback); return id; },
    cancelAnimationFrame: id => frames.delete(id),
    setTimeout: () => 0, clearTimeout() {}, setInterval: () => 0, clearInterval() {},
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
    else surface.querySelector('.keys-play').emit(type, event);
  };
  return {
    surface, window, document, play, note, chord, chooser, click, button, pointer,
    receive, project, close: () => socket.emit('close'),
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
