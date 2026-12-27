// SPDX-License-Identifier: AGPL-3.0-only

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';

const fallback = {
  '--background': '#12190f', '--panel': '#20291b', '--raised': '#20291b',
  '--sunken': '#12190f', '--ink': '#f1f4e9', '--muted': '#bac6ac',
  '--border': '#45503c', '--accent': '#d2f27d', '--warning': '#ffb98d',
};

class Element {
  children = [];
  classList = new Set();
  dataset = {};
  attributes = {};
  pixels = [];
  styles = {};
  style = {
    setProperty: (key, value) => this.styles[key] = value,
    removeProperty: key => delete this.styles[key],
  };

  constructor(tag) { this.tag = tag; }
  get firstElementChild() { return this.children[0]; }
  append(...children) {
    for (const child of children) child.parent = this;
    this.children.push(...children);
  }
  remove() { this.parent.children = this.parent.children.filter(child => child !== this); }
  setAttribute(key, value) { this.attributes[key] = value; }
  querySelector(tag) { return this.children.find(child => child.tag === tag); }
  querySelectorAll(query) {
    return this.children.flatMap(child => [
      ...(query === '[data-scene]' && child.dataset.scene !== undefined ? [child] : []),
      ...child.querySelectorAll(query),
    ]);
  }
  addEventListener() {}
  getContext() { return { fillRect: (...params) => this.pixels.push(params) }; }
}

function client() {
  const surface = new Element('surface');
  const root = new Element('html');
  const meta = new Element('meta');
  const document = {
    documentElement: root,
    createElement: tag => new Element(tag),
    getElementById: id => id === 'surface' ? surface : new Element(id),
    querySelector: () => meta,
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
    buildScenes();
    () => ({ receive, updateSurface, applyTheme: remoteTheme.receive, model, sceneSlots, clearSnapshots });
  `, {
    document,
    matchMedia: () => ({ matches: true, addEventListener() {} }),
    getComputedStyle: element => ({ getPropertyValue: key => element.styles[key] ?? fallback[key] ?? '' }),
  })();
  return { ...app, root, surface, meta };
}

test('Scenes consumes preview batches, clears deleted clips and follows desktop selection', () => {
  const app = client();
  const first = app.sceneSlots.get('5:0');
  const second = app.sceneSlots.get('5:1');
  app.receive({ t: 'clips', all: true, g: 4, s: [{
    id: 5, i: 0, nm: 'Synth line', col: '#87D5A6', k: 'n', n: [[8, 12, 60]],
  }] });
  assert.equal(first.firstElementChild.textContent, 'Synth line · Playing');
  assert.equal(first.attributes['aria-current'], 'true');
  assert.equal(first.styles['--clip-progress'], '25%');
  assert.equal(first.styles['--clip-color'], '#87D5A6');
  assert.deepEqual(first.querySelector('canvas').pixels, [[8, 9, 12, 3]]);

  app.model.screen = 'Mixer';
  app.receive({ t: 'clips', all: false, g: 4, s: [{
    id: 5, i: 1, nm: 'Kick', col: '#7BC4BA', k: 'p', p: [0, 99],
  }] });
  app.model.screen = 'Scenes';
  app.model.scene.sel = { row: 1 };
  app.updateSurface();
  assert.equal(first.attributes['aria-current'], 'false');
  assert.equal(app.surface.querySelectorAll('[data-scene]')[1].attributes['aria-current'], 'true');
  assert.equal(second.firstElementChild.textContent, 'Kick · Ready');
  assert.deepEqual(second.querySelector('canvas').pixels, [[0, 9.5, 31.5, 1], [32, 0, 31.5, 20]]);

  app.receive({ t: 'clips', all: false, g: 3, s: [{ id: 5, i: 1, k: 'x' }] });
  assert.equal(second.firstElementChild.textContent, 'Kick · Ready');
  app.receive({ t: 'clips', all: false, g: 4, s: [{ id: 5, i: 1, k: 'x' }] });
  assert.equal(second.firstElementChild.textContent, 'Synth · Ready');
  assert.equal(second.querySelector('canvas'), undefined);

  app.receive({ t: 'clips', all: false, g: 4, s: [{
    id: 5, i: 1, nm: 'Invalid', col: 'url(https://invalid.example)', k: 'p', p: [1000],
  }] });
  assert.equal(second.firstElementChild.textContent, 'Synth · Ready');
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
