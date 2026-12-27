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

function phone(saved, dark, hash = '') {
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
    URLSearchParams, location: { hash },
    sessionStorage: {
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

test('Follow NDMS and Follow phone select different live themes and restore the paired tab first paint', () => {
  const saved = new Map([['ndms-remote-pairing', 'synthetic-pairing']]);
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
  assert.deepEqual(phone(saved, false).appearance(), ['light', '#DCD6C5']);
  assert.deepEqual(phone(saved, true).appearance(), ['dark', '#0B0A09']);
  assert.deepEqual(phone(saved, false, '#p=0000').appearance(), ['dark', '#141619']);
  assert.equal(saved.has('ndms-remote-theme'), false);
});
