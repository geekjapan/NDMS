// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

const validColor = value => typeof value === 'string' && value.length === 7 && /^#[0-9a-f]{6}$/i.test(value);

function luminance(hex) {
  const channels = hex.match(/[0-9a-f]{2}/gi).map(pair => parseInt(pair, 16) / 255);
  const linear = channels.map(value => value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4);
  return linear[0] * 0.2126 + linear[1] * 0.7152 + linear[2] * 0.0722;
}

function contrast(a, b) {
  const first = luminance(a);
  const second = luminance(b);
  return (Math.max(first, second) + 0.05) / (Math.min(first, second) + 0.05);
}

function readableInk(fill, candidates) {
  const [first, second] = candidates;
  const a = contrast(fill, first), b = contrast(fill, second);
  if (Math.max(a, b) >= 4.5) return a >= b ? first : second;
  return contrast(fill, '#000000') >= 4.5 ? '#000000' : '#ffffff';
}

const remoteTheme = (() => {
  const storageKey = 'ndms-remote-theme';
  const root = document.documentElement;
  const phone = matchMedia('(prefers-color-scheme: dark)');
  const base = {
    BgApp: '--background', Panel: '--panel', SurfaceRaised: '--raised', BgSunken: '--sunken',
    TextPrimary: '--ink', TextMuted: '--muted', Rule: '--border', Accent: '--accent', Warning: '--warning',
  };
  const fills = {
    Accent: '--accent', AccentSoft: '--picked', Mute: '--mute', Solo: '--solo',
    Record: '--scene-recording', Success: '--scene-playing',
  };
  const radii = {
    card: '--radius-card', group: '--radius-group', field: '--radius-field', cell: '--radius-cell',
    valueBar: '--radius-value-bar', switch: '--radius-switch', fine: '--radius-fine',
  };
  const tokens = { ...base, ...fills };
  const defaults = {};
  for (const scheme of ['light', 'dark']) {
    root.dataset.theme = scheme;
    const style = getComputedStyle(root);
    defaults[scheme] = Object.fromEntries(Object.entries(tokens).map(([token, property]) =>
      [token, style.getPropertyValue(property).trim()]));
  }

  let last = null;
  let followPhone = false;
  let applied = {};
  let onChange;

  function checked(entry) {
    if (typeof entry?.dark !== 'boolean') return null;
    const c = {}, r = {};
    for (const token of Object.keys(tokens)) {
      const value = entry.c?.[token];
      if (validColor(value)) c[token] = value;
      else if (value !== undefined) return null;
    }
    const palette = { ...defaults[entry.dark ? 'dark' : 'light'], ...c };
    const readable = (ink, ...fills) => fills.every(fill => contrast(palette[ink], palette[fill]) >= 4.5);
    if (!readable('TextPrimary', 'BgApp', 'Panel', 'SurfaceRaised', 'BgSunken') ||
        !readable('TextMuted', 'BgApp', 'Panel', 'SurfaceRaised')) return null;
    for (const step of Object.keys(radii)) {
      const value = entry.r?.[step];
      if (Number.isFinite(value) && value >= 0 && value <= 24) r[step] = value;
    }
    // One local font family, quoted as a name. CSS syntax and remote font sources are outside this field.
    const font = typeof entry.font === 'string' ? entry.font.trim() : '';
    return { dark: entry.dark, c, r, ...(/^[\p{L}\p{M}\p{N} ._-]{1,100}$/u.test(font) ? { font } : {}) };
  }

  function checkedTheme(on, dark, light, ink) {
    const active = checked(on);
    if (!active) return null;
    const darkPick = checked(dark);
    const lightPick = checked(light);
    return {
      on: active,
      dark: darkPick?.dark ? darkPick : null,
      light: lightPick?.dark === false ? lightPick : null,
      ink: [0, 1].map(index => Array.isArray(ink) && validColor(ink[index]) ? ink[index] : ['#17181a', '#ffffff'][index]),
    };
  }

  function paint() {
    const phonePick = last?.[phone.matches ? 'dark' : 'light'];
    const entry = followPhone ? phonePick ?? last?.on : last?.on;
    const dark = entry?.dark ?? (!followPhone || phone.matches);
    const scheme = dark ? 'dark' : 'light';
    const palette = { ...defaults[scheme], ...entry?.c };
    const ink = last?.ink ?? ['#17181a', '#ffffff'];
    const vars = {};
    if (!entry?.c.AccentSoft && entry?.c.Accent) {
      const tint = [1, 3, 5].map(offset => {
        const accent = parseInt(palette.Accent.slice(offset, offset + 2), 16);
        const panel = parseInt(palette.Panel.slice(offset, offset + 2), 16);
        return Math.round(accent * .17 + panel * .83).toString(16).padStart(2, '0');
      }).join('');
      palette.AccentSoft = vars['--picked'] = `#${tint}`;
    }
    for (const [token, property] of Object.entries(tokens)) {
      if (entry && Object.hasOwn(entry.c, token)) vars[property] = entry.c[token];
    }
    const inkOnPanels = color => [palette.BgApp, palette.Panel, palette.SurfaceRaised]
      .every(fill => contrast(color, fill) >= 4.5) ? color : palette.TextPrimary;
    vars['--ready-ink'] = inkOnPanels(palette.Accent);
    vars['--warning'] = inkOnPanels(palette.Warning);
    if (entry?.font) vars['--skin-font'] = `"${entry.font}"`;
    for (const [step, value] of Object.entries(entry?.r ?? {})) vars[radii[step]] = `${value}px`;
    for (const [token, property] of Object.entries(fills)) {
      if (validColor(palette[token])) vars[`${property}-ink`] = readableInk(palette[token], ink);
    }
    root.dataset.theme = scheme;
    for (const property of Object.keys(applied)) if (!Object.hasOwn(vars, property)) root.style.removeProperty(property);
    for (const [property, value] of Object.entries(vars)) root.style.setProperty(property, value);
    applied = vars;
    document.querySelector('meta[name="theme-color"]')?.setAttribute('content', palette.BgApp);
    onChange?.();
  }

  function store() {
    try {
      localStorage.setItem(storageKey, JSON.stringify({ theme: last, followPhone }));
      sessionStorage.removeItem(storageKey);
    } catch { /* Theme remains available for the current page. */ }
  }

  function forget() {
    last = null;
    followPhone = false;
    try { localStorage.removeItem(storageKey); } catch { /* Storage may be unavailable. */ }
    try { sessionStorage.removeItem(storageKey); } catch { /* Old per-tab cache. */ }
    paint();
  }

  try {
    // An open tab may still hold the previous shell's theme. Revalidate it before saving.
    const saved = localStorage.getItem(storageKey);
    const cached = JSON.parse(saved ?? sessionStorage.getItem(storageKey));
    last = checkedTheme(cached?.theme?.on, cached?.theme?.dark, cached?.theme?.light, cached?.theme?.ink);
    followPhone = cached?.followPhone === true;
    if (saved === null && last) store();
  } catch { /* Use the built-in theme. */ }
  paint();
  phone.addEventListener('change', () => { if (followPhone) paint(); });

  return {
    receive(message) {
      const pick = key => typeof key === 'string' && message?.th && Object.hasOwn(message.th, key) ? message.th[key] : null;
      const next = checkedTheme(pick(message?.on), pick(message?.dark), pick(message?.light), message?.ink);
      if (!next) return;
      last = next;
      paint();
      store();
    },
    forget,
    bind(select, refresh) {
      onChange = () => {
        select.value = followPhone ? 'phone' : 'host';
        refresh();
      };
      select.value = followPhone ? 'phone' : 'host';
      select.addEventListener('change', () => {
        followPhone = select.value === 'phone';
        paint();
        store();
      });
    },
    // What the Theme choice wears now, and where it comes from, as Nota's Sheets.svelte.
    wearing() {
      if (!last) return 'Until NDMS answers: Studio Dark';
      const mode = phone.matches ? 'dark' : 'light';
      return followPhone && last[mode] ? `NDMS’s ${mode}-mode theme` : 'As NDMS wears it';
    },
    trackInk(fill) { return readableInk(fill, last?.ink ?? ['#17181a', '#ffffff']); },
  };
})();
