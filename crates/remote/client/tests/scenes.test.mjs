// SPDX-License-Identifier: AGPL-3.0-only

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';

const fallback = {
  '--background': '#141619', '--panel': '#1f2226', '--raised': '#282c31',
  '--sunken': '#111316', '--ink': '#edeff1', '--muted': '#a7afb8',
  '--border': '#34383d', '--accent': '#ffb775', '--warning': '#fdb66c',
};

class Element {
  children = [];
  classes = new Set();
  classList = { add: value => this.classes.add(value), contains: value => this.classes.has(value) };
  dataset = {};
  attributes = {};
  pixels = [];
  listeners = new Map();
  isConnected = true;
  box = { left: 0, top: 0, right: 64, bottom: 20, width: 64, height: 20 };
  styles = {};
  style = {
    setProperty: (key, value) => this.styles[key] = value,
    removeProperty: key => delete this.styles[key],
  };

  constructor(tag) { this.tag = tag; }
  get firstElementChild() { return this.children[0]; }
  get lastElementChild() { return this.children.at(-1); }
  get nextElementSibling() { return this.parent.children[this.parent.children.indexOf(this) + 1]; }
  append(...children) {
    for (const child of children) child.parent = this;
    this.children.push(...children);
  }
  remove() { this.parent.children = this.parent.children.filter(child => child !== this); }
  replaceChildren(...children) {
    for (const child of this.children) child.isConnected = false;
    this.children = [];
    this.append(...children);
  }
  contains(child) { return this.children.some(element => element === child || element.contains(child)); }
  focus() {}
  setAttribute(key, value) { this.attributes[key] = value; }
  querySelector(query) { return this.querySelectorAll(query)[0]; }
  querySelectorAll(query) {
    const data = /^\[data-([a-z-]+)(?:="([^"]*)")?\]$/.exec(query);
    const key = data?.[1].replace(/-([a-z])/g, (_, letter) => letter.toUpperCase());
    const matches = child => key ? child.dataset[key] !== undefined &&
      (data[2] === undefined || String(child.dataset[key]) === data[2])
      : query.startsWith('.') ? child.className === query.slice(1)
        : child.tag === query;
    return this.children.flatMap(child => [
      ...(matches(child) ? [child] : []), ...child.querySelectorAll(query),
    ]);
  }
  addEventListener(type, callback) {
    this.listeners.set(type, [...(this.listeners.get(type) ?? []), callback]);
  }
  emit(type, fields = {}) {
    for (const listener of this.listeners.get(type) ?? []) listener({ detail: 0, ...fields });
  }
  getBoundingClientRect() { return this.box; }
  getContext() { return { setTransform() {}, fillRect: (...params) => this.pixels.push(params) }; }
}

function client(saved = new Map()) {
  const surface = new Element('surface');
  const root = new Element('html');
  const meta = new Element('meta');
  const elements = new Map([['surface', surface]]);
  const sent = [];
  const timers = new Map();
  let timerId = 0;
  let observe;
  const document = {
    documentElement: root,
    createElement: tag => new Element(tag),
    getElementById(id) {
      if (id === 'master-volume') return null;
      if (!elements.has(id)) elements.set(id, new Element(id));
      return elements.get(id);
    },
    querySelector: () => meta,
    querySelectorAll: () => [],
  };
  const theme = readFileSync(new URL('../theme.js', import.meta.url), 'utf8');
  const source = readFileSync(new URL('../client.js', import.meta.url), 'utf8');
  // Run the renderer without the browser bootstrap or a WebSocket.
  const boundary = source.indexOf("byId('pair-form').addEventListener");
  assert.ok(boundary > 0);
  const app = runInNewContext(theme + source.slice(0, boundary) + `
    model.project = { tracks: [{ id: 5, name: 'Synth', kind: 'inst', color: '#7BC4BA' }],
      you: 5, g: 4, access: 'control', scenes: 2 };
    model.scene = { n: 2, tr: [{ id: 5, c: [[3, 4, 0.25], [1, 4, 0]] }], sel: { id: 5, i: 0 } };
    model.fresh = true;
    model.link = 'ready';
    model.screen = 'Scenes';
    model.socket = { readyState: WebSocket.OPEN, send: recordMessage };
    bindSessionGrid(byId('session-grid'));
    refresh();
    () => ({ receive, updateSurface, applyTheme: remoteTheme.receive, model, sceneSlots, clearSnapshots, selectScreen });
  `, {
    document, recordMessage: raw => sent.push(JSON.parse(raw)),
    window: { devicePixelRatio: 2 }, navigator: {}, performance, clearInterval() {},
    requestAnimationFrame: () => 0,
    WebSocket: { OPEN: 1 },
    Option: class extends Element { constructor(name, id) { super('option'); this.value = id; this.textContent = name; } },
    localStorage: { getItem: key => saved.get(key) ?? null, setItem: (key, value) => saved.set(key, value) },
    setTimeout(callback) { timers.set(++timerId, callback); return timerId; },
    clearTimeout: id => timers.delete(id),
    ResizeObserver: class { constructor(callback) { observe = callback; } observe() {} unobserve() {} },
    matchMedia: () => ({ matches: true, addEventListener() {} }),
    getComputedStyle: element => ({
      color: element.parent?.parent?.styles['--clip-ink'] ?? '#111111',
      getPropertyValue: key => element.styles[key] ?? fallback[key] ?? '',
    }),
  })();
  return { ...app, root, surface, meta, sent, gridSetting: document.getElementById('session-grid'),
    flushHold: () => { for (const callback of timers.values()) callback(); },
    resize: (canvas, width, height) => {
      canvas.box = { ...canvas.box, width, height };
      observe([{ target: canvas }]);
    },
  };
}

test('Scenes consumes preview batches, clears deleted clips and follows desktop selection', () => {
  const app = client();
  const first = app.sceneSlots.get('5:0');
  const second = app.sceneSlots.get('5:1');
  app.receive({ t: 'clips', all: true, g: 4, s: [{
    id: 5, i: 0, nm: 'Synth line', col: '#87D5A6', k: 'n', n: [[8, 12, 60]],
  }] });
  assert.equal(first.firstElementChild.textContent, 'Synth line');
  assert.equal(first.attributes['aria-current'], 'true');
  assert.equal(first.styles['--clip-progress'], '25%');
  assert.equal(first.styles['--clip-color'], '#87D5A6');
  assert.equal(first.attributes['aria-label'], 'Synth line · Playing');
  assert.equal(first.children[1].textContent, '1 bar');
  const midiPreview = first.querySelector('canvas');
  assert.deepEqual(midiPreview.pixels, [[8, 0, 12, 3]]);
  assert.equal(midiPreview.width, 128);
  app.resize(midiPreview, 128, 24);
  assert.deepEqual(midiPreview.pixels.at(-1), [16, 0, 24, 3]);
  assert.equal(midiPreview.width, 256);

  app.model.screen = 'Mixer';
  app.receive({ t: 'clips', all: false, g: 4, s: [{
    id: 5, i: 1, nm: 'Kick', col: '#7BC4BA', k: 'p', p: [0, 99],
  }] });
  app.model.screen = 'Scenes';
  app.model.scene.sel = { row: 1 };
  app.updateSurface();
  assert.equal(first.attributes['aria-current'], 'false');
  assert.equal(app.surface.querySelectorAll('[data-scene]')[1].attributes['aria-current'], 'true');
  assert.equal(second.firstElementChild.textContent, 'Kick');
  assert.deepEqual(second.querySelector('canvas').pixels, [[0, 9.5, 19.84, 1], [32, 0, 19.84, 20]]);

  app.receive({ t: 'clips', all: false, g: 3, s: [{ id: 5, i: 1, k: 'x' }] });
  assert.equal(second.firstElementChild.textContent, 'Kick');
  app.receive({ t: 'clips', all: false, g: 4, s: [{ id: 5, i: 1, k: 'x' }] });
  assert.equal(second.firstElementChild.textContent, 'Synth');
  assert.equal(second.querySelector('canvas'), undefined);

  app.receive({ t: 'clips', all: false, g: 4, s: [{
    id: 5, i: 1, nm: 'Invalid', col: 'url(https://invalid.example)', k: 'p', p: [1000],
  }] });
  assert.equal(second.firstElementChild.textContent, 'Synth');
  app.clearSnapshots();
  assert.equal(app.model.clips.size, 0);
});

test('Scenes respects host theme colors, radii and readable-ink fallback', () => {
  const app = client();
  app.applyTheme({ on: 'class', ink: ['#17181A', '#FFFFFF'], th: { class: {
    dark: true, r: { card: 1, field: 1, cell: 1 },
    c: { BgApp: '#0B0A09', Panel: '#141310', TextPrimary: '#E9E4D8', Accent: '#D8A03D',
      Success: '#87D5A6', Record: '#FC9087' },
  } } });
  assert.equal(app.root.styles['--scene-playing'], '#87D5A6');
  assert.equal(app.root.styles['--scene-recording'], '#FC9087');
  assert.equal(app.root.styles['--radius-cell'], '1px');
  assert.equal(app.root.styles['--accent-ink'], '#17181A');
  assert.equal(app.meta.attributes.content, '#0B0A09');
  app.applyTheme({ on: 'broken', th: { broken: {
    dark: false, c: { Accent: '#12190f', Success: 'url(https://invalid.example)' },
  } } });
  assert.equal(app.root.dataset.theme, 'dark');
  assert.equal(app.root.styles['--scene-playing'], '#87D5A6');
  assert.equal(app.root.styles['--radius-cell'], '1px');
  assert.equal(app.root.styles['--accent'], '#D8A03D');
});

test('Session grid follows the current host axis until the phone saves an override', () => {
  const storage = new Map();
  const app = client(storage);
  const scene = { t: 'ses', g: 4, n: 2, tr: [{ id: 5, c: [[3, 4, 0.25], [1, 2, 0]] }] };
  const slotArea = app => app.sceneSlots.get('5:1').parent.style.gridArea;
  const secondSceneArea = () => app.surface.querySelectorAll('[data-scene]')[1].parent.style.gridArea;
  assert.equal(app.gridSetting.value, 'nota');
  assert.equal(slotArea(app), '3 / 2');

  app.receive({ ...scene, ax: 'across' });
  assert.equal(slotArea(app), '2 / 3');
  assert.equal(secondSceneArea(), '1 / 3');

  app.gridSetting.value = 'down';
  app.gridSetting.emit('change');
  assert.equal(slotArea(app), '3 / 2');
  assert.equal(secondSceneArea(), '3 / 1');
  assert.equal(client(storage).gridSetting.value, 'down');

  app.gridSetting.value = 'across';
  app.gridSetting.emit('change');
  app.receive(scene);
  assert.equal(slotArea(app), '2 / 3');
  assert.equal(slotArea(client(storage)), '2 / 3');

  app.gridSetting.value = 'nota';
  app.gridSetting.emit('change');
  assert.equal(slotArea(app), '3 / 2');
  app.receive({ ...scene, g: 3, ax: 'across' });
  assert.equal(slotArea(app), '3 / 2');
  assert.deepEqual(app.sent, []);
});

test('folded group summaries act on a single group target and share folding with Mixer', () => {
  const storage = new Map();
  const app = client(storage);
  const project = { t: 'proj', g: 4, rev: 2, you: 5, scenes: 2, access: 'control', tracks: [
    { id: 7, kind: 'group', name: 'Band', color: '#11AA77' },
    { id: 12, kind: 'group', name: 'Nested', grp: 7 },
    { id: 5, kind: 'inst', name: 'Synth', grp: 12, color: '#99CCAA' },
    { id: 8, kind: 'audio', name: 'Bass', grp: 7, color: '#CC99AA' },
    { id: 9, kind: 'return', name: 'Return', grp: 7 },
  ] };
  const session = { t: 'ses', g: 4, n: 2, tr: [
    { id: 7, k: [5, 8, 9, 12, 5], c: [] },
    { id: 12, k: [5], c: [] },
    { id: 5, w: 0, c: [[3, 4, 0.5], [0, 0, 0]] },
    { id: 8, c: [[1, 4, 0], [0, 0, 0]] },
    { id: 9, c: [[1, 4, 0], [0, 0, 0]] },
  ] };
  app.receive(project);
  app.receive(session);

  const fold = () => app.surface.querySelector('[data-track-group="7"]');
  assert.equal(fold().attributes['aria-expanded'], 'false');
  assert.equal(app.surface.querySelector('[data-track-group="12"]'), undefined);
  assert.equal(app.surface.querySelector('[data-slot="5"]'), undefined);

  const group = app.sceneSlots.get('7:0');
  const empty = app.sceneSlots.get('7:1');
  assert.equal(group.firstElementChild.textContent, '2 of 2');
  assert.equal(group.attributes['aria-label'], 'Band · scene 1: 2 of 2 tracks, playing, queued');
  assert.deepEqual(group.children[1].children.map(bar => bar.dataset.state), [3, 1]);
  assert.equal(empty.disabled, true);
  group.emit('click');
  const touch = { button: 0, pointerId: 1, clientX: 30, clientY: 10 };
  group.emit('pointerdown', touch);
  app.flushHold();
  group.emit('pointerup', touch);
  group.emit('click', { detail: 1 });
  app.surface.querySelectorAll('button').find(button => button.textContent === 'Stop Band').emit('click');
  empty.emit('click');
  assert.deepEqual(app.sent, [
    { t: 'launch', id: 7, i: 0, g: 4 },
    { t: 'cancel', id: 7, i: 0, g: 4 },
    { t: 'stopSlot', id: 7, g: 4 },
  ]);

  app.receive({ t: 'mix', g: 4, ch: project.tracks.map(({ id }) => [id, 1, 0, false, false, false, 0, 0]) });
  app.selectScreen('Mixer');
  assert.equal(fold().attributes['aria-expanded'], 'false');
  assert.equal(app.surface.querySelector('[data-mix="8"]'), undefined);
  fold().emit('click');
  assert.equal(fold().attributes['aria-expanded'], 'true');
  const bass = app.surface.querySelector('[data-mix="8"]');
  assert.ok(bass);
  assert.equal(app.surface.querySelector('[data-mix="5"]'), undefined);
  bass.querySelector('[data-kind="vol"]').parent.emit('pointerdown', {
    button: 0, pointerId: 2, preventDefault() {},
  });
  fold().emit('click');
  assert.deepEqual(app.sent.filter(message => message.t === 'vol'), [
    { t: 'vol', id: 8, v: 1, ph: 1, g: 4 },
    { t: 'vol', id: 8, v: 1, ph: 2, g: 4 },
  ]);
  fold().emit('click');

  app.selectScreen('Scenes');
  assert.equal(fold().attributes['aria-expanded'], 'true');
  assert.ok(app.sceneSlots.get('8:0'));
  assert.equal(app.sceneSlots.get('5:0'), undefined);
  app.surface.querySelector('[data-track-group="12"]').emit('click');
  assert.ok(app.sceneSlots.get('5:0'));
  const reopened = client(storage);
  reopened.receive(project);
  reopened.receive(session);
  assert.ok(reopened.sceneSlots.get('5:0'));

  app.receive({ ...project, access: 'play' });
  assert.equal(app.sceneSlots.get('7:0').disabled, true);
  app.sceneSlots.get('7:0').emit('click');
  assert.equal(app.sent.filter(message => message.t === 'launch').length, 1);
});

test('Scenes displays the pending take, grows its recording preview and removes an abandoned take', () => {
  const app = client();
  const slot = app.sceneSlots.get('5:1');
  const grid = { t: 'ses', g: 4, n: 2 };
  const state = state => app.receive({ ...grid, tr: [{ id: 5, c: [[3, 4, 0.25], [state, 0, 0]] }] });
  const wire = { t: 'clips', g: 4, all: false };
  const take = { id: 5, i: 1, nm: 'Synth 2', col: '#7BC4BA', rec: true, k: 'p' };
  state(5);
  app.receive({ ...wire, s: [{ ...take, p: [] }] });
  assert.equal(slot.children[1].textContent, 'Rec');
  assert.equal(slot.attributes['aria-label'], 'Synth 2 · Recording');
  assert.equal(slot.querySelector('canvas'), undefined);

  state(4);
  app.receive({ ...wire, s: [{ ...take, p: [99] }] });
  const canvas = slot.querySelector('canvas');
  assert.deepEqual(canvas.pixels, [[0, 0, 39.68, 20]]);
  app.receive({ ...wire, s: [{ ...take, p: [99, 50] }] });
  assert.deepEqual(canvas.pixels.slice(1).map(([x]) => x), [0, 32]);

  state(0);
  app.receive({ ...wire, s: [{ id: 5, i: 1, k: 'x' }] });
  assert.equal(slot.querySelector('canvas'), undefined);
  assert.equal(slot.children[1].textContent, '');
  assert.equal(slot.disabled, true);
});

test('Scenes restores every expanded group and previews the last playable track', () => {
  const ids = Array.from({ length: 129 }, (_, index) => index + 1);
  const app = client(new Map([['ndms-remote-open-groups', JSON.stringify(ids)]]));
  const tracks = ids.map(id => ({ id: id + 200, kind: 'inst', name: 'Track ' + id, grp: 129 }));
  const group = { id: 129, kind: 'group', name: 'Last group' };
  app.receive({ t: 'proj', g: 4, rev: 2, you: 201, scenes: 1, access: 'control', tracks: [group, ...tracks] });
  app.receive({ t: 'ses', g: 4, n: 1, tr: [
    { id: 129, k: tracks.map(track => track.id), c: [] },
    ...tracks.map(({ id }) => ({ id, c: [[1, 4, 0]] })),
  ] });
  const last = app.sceneSlots.get('329:0');
  assert.ok(last);
  app.receive({ t: 'clips', all: true, g: 4, s: [
    { id: 329, i: 0, nm: 'Last clip', col: '#87D5A6', k: 'n', n: [[8, 12, 60]] },
  ] });
  assert.equal(last.firstElementChild.textContent, 'Last clip');
  last.emit('click');
  assert.deepEqual(app.sent, [{ t: 'launch', id: 329, i: 0, g: 4 }]);
});
