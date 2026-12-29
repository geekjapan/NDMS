// SPDX-License-Identifier: AGPL-3.0-only

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';

const script = readFileSync(new URL('../theme.js', import.meta.url), 'utf8');
const css = readFileSync(new URL('../style.css', import.meta.url), 'utf8');
const variables = block => Object.fromEntries([...block.matchAll(/(--[a-z-]+): ([^;]+);/g)]
  .map(([, property, value]) => [property, value]));
const [darkDefaults, lightDefaults] = [...css.matchAll(/^:root(?:\[data-theme="light"\])? \{([^}]+)\}/gm)]
  .map(([, block]) => variables(block));

function phone(saved, dark) {
  const properties = new Map();
  const root = {
    dataset: {},
    style: {
      setProperty: (key, value) => properties.set(key, value),
      removeProperty: key => properties.delete(key),
    },
  };
  let changeScheme, changePreference, chrome;
  const scheme = { matches: dark, addEventListener: (_, callback) => { changeScheme = callback; } };
  const select = { addEventListener: (_, callback) => { changePreference = callback; } };
  const fill = property => properties.get(property) ??
    (root.dataset.theme === 'light' ? lightDefaults[property] : undefined) ?? darkDefaults[property] ?? '';
  const theme = runInNewContext(script + '\nremoteTheme', {
    localStorage: {
      getItem: key => saved.get(key) ?? null,
      setItem: (key, value) => saved.set(key, value),
      removeItem: key => saved.delete(key),
    },
    document: {
      documentElement: root,
      querySelector: () => ({ setAttribute: (_, value) => { chrome = value; } }),
    },
    matchMedia: () => scheme,
    getComputedStyle: () => ({ getPropertyValue: fill }),
  });
  return {
    receive: theme.receive, fill,
    appearance: () => [root.dataset.theme, chrome],
    bind: () => theme.bind(select, () => {}),
    prefer(value) {
      select.value = value;
      changePreference();
    },
    setDark(matches) {
      scheme.matches = matches;
      changeScheme();
    },
  };
}

test('Follow NDMS and Follow phone select different live themes and restore the first paint after closing the paired tab', () => {
  const saved = new Map();
  const theme = phone(saved, true);
  theme.bind();
  assert.deepEqual(theme.appearance(), ['dark', '#141619']);

  const packet = {
    t: 'theme', on: 'preview', dark: 'ndms-studio', light: 'ndms-studio-light',
    th: {
      preview: { dark: true, c: { BgApp: '#201720', Private: '#000000' }, r: { card: 13, private: 2 }, font: 'Demo Family' },
      'ndms-studio': { dark: true, c: { BgApp: '#141619' } },
      'ndms-studio-light': { dark: false, c: { BgApp: '#C9CBCF' } },
    },
  };
  theme.receive(packet);
  theme.setDark(false);
  assert.deepEqual(theme.appearance(), ['dark', '#201720']);
  assert.equal(theme.fill('--skin-font'), '"Demo Family"');
  assert.equal(theme.fill('--radius-card'), '13px');
  assert.deepEqual(JSON.parse(saved.get('ndms-remote-theme')).theme.on, {
    dark: true, c: { BgApp: '#201720' }, r: { card: 13 }, font: 'Demo Family',
  });

  theme.prefer('phone');
  assert.deepEqual(theme.appearance(), ['light', '#C9CBCF']);
  assert.equal(theme.fill('--skin-font'), 'Geist');
  assert.equal(theme.fill('--radius-card'), '9px');
  theme.setDark(true);
  assert.deepEqual(theme.appearance(), ['dark', '#141619']);

  const classic = {
    t: 'theme', on: 'ndms-classic', dark: 'ndms-classic', light: 'ndms-classic-light',
    th: {
      'ndms-classic': { dark: true, c: { BgApp: '#0B0A09' } },
      'ndms-classic-light': { dark: false, c: { BgApp: '#DCD6C5' } },
    },
  };
  theme.receive(classic);
  assert.deepEqual(theme.appearance(), ['dark', '#0B0A09']);
  theme.setDark(false);
  assert.deepEqual(theme.appearance(), ['light', '#DCD6C5']);
  const returning = phone(saved, false);
  assert.deepEqual(returning.appearance(), ['light', '#DCD6C5']);
  returning.setDark(true);
  assert.deepEqual(returning.appearance(), ['dark', '#0B0A09']);
});

test('A paired phone applies all user corners and locally available typeface choices across live theme switches', () => {
  const saved = new Map();
  const phoneTheme = phone(saved, true);
  phoneTheme.bind();
  const th = {
    night: { dark: true, font: 'Night Family', r: { card: 0, group: 1, field: 2, cell: 3, valueBar: 4, switch: 5, fine: 6 } },
    day: { dark: false, font: 'Day Family', r: { card: 12.5, group: 8, field: 6, cell: 4, valueBar: 2, switch: 1, fine: 0 },
      c: { Accent: '#ff9900', Warning: '#ee9900' } },
    stock: { dark: false },
  };
  const corners = target => ['card', 'group', 'field', 'cell', 'value-bar', 'switch', 'fine']
    .map(step => target.fill(`--radius-${step}`));
  phoneTheme.receive({ on: 'night', dark: 'night', light: 'day', th });
  assert.deepEqual(corners(phoneTheme), ['0px', '1px', '2px', '3px', '4px', '5px', '6px']);
  assert.equal(phoneTheme.fill('--skin-font'), '"Night Family"');

  phoneTheme.setDark(false);
  phoneTheme.prefer('phone');
  assert.deepEqual(corners(phoneTheme), ['12.5px', '8px', '6px', '4px', '2px', '1px', '0px']);
  assert.equal(phoneTheme.fill('--skin-font'), '"Day Family"');
  assert.equal(phoneTheme.fill('--accent'), '#ff9900');
  assert.equal(phoneTheme.fill('--ready-ink'), '#16171a');
  assert.equal(phoneTheme.fill('--warning'), '#16171a');
  assert.deepEqual(corners(phone(saved, false)), corners(phoneTheme));

  phoneTheme.prefer('host');
  phoneTheme.receive({ on: 'stock', dark: 'night', light: 'stock', th });
  assert.deepEqual(corners(phoneTheme), ['9px', '7px', '6px', '5px', '4px', '3px', '2px']);
  assert.equal(phoneTheme.fill('--skin-font'), 'Geist');
});

test('Follow phone uses the active skin when the host omits the matching scheme', () => {
  const saved = new Map();
  const theme = phone(saved, false);
  theme.bind();
  theme.prefer('phone');
  theme.receive({ on: 'only', th: { only: { dark: true, c: { BgApp: '#201720' } } } });
  assert.deepEqual(theme.appearance(), ['dark', '#201720']);
  assert.deepEqual(phone(saved, false).appearance(), ['dark', '#201720']);
});
