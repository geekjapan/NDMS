// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// WebSocket v1 message shapes follow Nota Remote at ea4778c2.

const byId = id => document.getElementById(id);
const status = byId('status');
const surface = byId('surface');
const tracks = byId('tracks');
const noteNames = ['C', 'C♯', 'D', 'D♯', 'E', 'F', 'F♯', 'G', 'G♯', 'A', 'A♯', 'B'];
const title = pitch => noteNames[pitch % 12] + (Math.floor(pitch / 12) - 1);
const isPitch = pitch => Number.isInteger(pitch) && pitch >= 0 && pitch <= 127;

const model = {
  socket: null,
  connection: 0,
  token: '',
  code: '',
  project: null,
  fresh: false,
  transport: null,
  mix: null,
  scene: null,
  macros: null,
  xy: null,
  art: null,
  lit: new Set(),
  screen: 'Pads',
  screenPicked: false,
  octave: 3,
  link: 'pair',
  host: '',
  via: '',
  rtt: -1,
  retries: 0,
};

let retryTimer;
let pingTimer;
let handshakeTimer;
let lastPong;
let surfaceKey;
let trackKey;
let sectionKey;
let xyPoint = [.5, .5];
let xyMotion;
let xySelection;
let xyRevision;
let xyHold = true;
let taps = [];
const presses = new Map();
const gestures = new Map();
const tapPresses = new Map();
const ccControllers = Array.from({ length: 120 }, (_, cc) => cc)
  .filter(cc => cc !== 6 && cc !== 38 && (cc < 96 || cc > 101));
const pedal = cc => cc === 64 || cc === 66 || cc === 69;
const ccStorage = 'ndms-remote-cc-sliders';
const ccSliders = restoreCcSliders();
const ccPedals = new Map();
let ccPointer;
let ccSelection;
let ccEditing = -1;
let showArt = false;

const connected = () => model.link === 'ready';
const live = () => connected() && model.fresh;
const canControl = () => live() && model.project?.access === 'control';
const track = () => model.project?.tracks.find(candidate => candidate.id === model.project.you);
const playable = item => ['inst', 'drum', 'audio'].includes(item.kind);
const macros = () => model.macros?.id === model.project?.you ? model.macros : null;
const midiTrack = () => ['inst', 'drum'].includes(track()?.kind);

function raw(message) {
  if (model.socket?.readyState !== WebSocket.OPEN) return false;
  try {
    model.socket.send(JSON.stringify(message));
    return true;
  } catch {
    return false;
  }
}

function send(message) {
  if (!live()) return false;
  const g = model.project?.g;
  return raw(Number.isSafeInteger(g) ? { ...message, g } : message);
}

function edit(message) {
  return canControl() && send(message);
}

function heldPitches() {
  return [...new Set(presses.values())];
}

function noteOn(key, pitch) {
  if (!track() || !isPitch(pitch) || presses.has(key)) return;
  if (heldPitches().includes(pitch) || send({ t: 'on', p: pitch, v: 0.8 })) {
    presses.set(key, pitch);
    updateLights();
  }
}

function noteOff(key) {
  const pitch = presses.get(key);
  if (pitch === undefined) return;
  presses.delete(key);
  if (!heldPitches().includes(pitch)) send({ t: 'off', p: pitch });
  updateLights();
}

function clearPresses(release) {
  const pitches = heldPitches();
  presses.clear();
  if (release) {
    for (const pitch of pitches) send({ t: 'off', p: pitch });
  }
  updateLights();
}

function setStatus(link, detail) {
  model.link = link;
  status.textContent = detail;
  status.dataset.state = link;
  byId('host').textContent = model.host;
  byId('pair-form').hidden = connected();
  byId('pair-form').querySelector('button[type="submit"]').disabled = link === 'connecting';
  byId('rejoin').hidden = !model.token || link === 'connecting' || connected();
  refresh();
}

function notice(message) {
  byId('notice').textContent = message;
}

function clearSnapshots() {
  model.transport = null;
  model.mix = null;
  model.scene = null;
  model.macros = null;
  model.art = null;
  ccSelection = undefined;
  xySelection = undefined;
  clearXy();
  model.lit.clear();
  surfaceKey = undefined;
}

const pairingKey = 'ndms-remote-pairing';

function savePairing(value) {
  try {
    if (value) sessionStorage.setItem(pairingKey, value);
    else sessionStorage.removeItem(pairingKey);
  } catch {
    // Browsers that disallow storage can still reconnect within this page.
  }
}

function forgetProject() {
  model.project = null;
  model.fresh = false;
  clearSnapshots();
  trackKey = undefined;
  applyTheme();
}

function stopSocket() {
  clearTimeout(retryTimer);
  clearInterval(pingTimer);
  clearTimeout(handshakeTimer);
  const socket = model.socket;
  model.socket = null;
  socket?.close();
}

function retry() {
  if (!model.token) {
    model.code = '';
    setStatus('pair', 'Host unavailable');
    return;
  }
  setStatus('lost', 'Connection lost. Reconnecting…');
  const delay = Math.min(3000, 400 * 2 ** model.retries++);
  retryTimer = setTimeout(connect, delay);
}

function sessionLost() {
  clearPresses(false);
  finishGestures(false);
  finishCc(false);
  xySelection = undefined;
  model.fresh = false;
  model.lit.clear();
  updateLights();
  stopSocket();
  retry();
}

function connect() {
  clearPresses(true);
  finishGestures(true);
  finishCc(true);
  model.fresh = false;
  stopSocket();
  if (!model.token && !model.code) {
    setStatus('pair', 'Awaiting pairing');
    return;
  }
  notice('');
  setStatus('connecting', 'Connecting…');
  const url = new URL('/ws', location.href);
  url.protocol = location.protocol === 'https:' ? 'wss:' : 'ws:';
  let socket;
  try {
    socket = new WebSocket(url);
  } catch {
    retry();
    return;
  }
  model.socket = socket;
  handshakeTimer = setTimeout(() => {
    if (model.socket === socket && !connected()) sessionLost();
  }, 5000);
  socket.addEventListener('open', () => {
    if (model.socket !== socket) return;
    const previous = model.code ? null : model.project;
    const identity = {
      v: 1, name: 'NDMS Remote', model: 'Browser',
      track: Number.isSafeInteger(previous?.you) && previous.you > 0 ? previous.you : 0,
      screen: model.screen, follow: previous?.follow !== false, fc: true, pg: 1,
    };
    raw(model.code ? { t: 'pair', code: model.code, ...identity } : {
      t: 'hello', token: model.token, ...identity,
    });
  });
  socket.addEventListener('message', ({ data }) => {
    if (model.socket !== socket || typeof data !== 'string') return;
    let message;
    try { message = JSON.parse(data); } catch { return; }
    if (message && typeof message === 'object') receive(message);
  });
  socket.addEventListener('close', () => {
    if (model.socket === socket) sessionLost();
  });
}

function ping() {
  if (performance.now() - lastPong > 4000) {
    sessionLost();
    return;
  }
  raw({ t: 'ping', c: performance.now(), rtt: model.rtt, h: heldPitches() });
}

const denied = {
  forgotten: 'Access revoked. Pair again with a new code from NDMS.',
  revoked: 'Access revoked. Pair again with a new code from NDMS.',
  code: 'Pairing code expired or incorrect. Open NDMS for a new code.',
  expired: 'Pairing code expired. Open NDMS for a new code.',
  locked: 'Too many attempts. Wait and try a new code from NDMS.',
  rate: 'Too many attempts. Wait and try a new code from NDMS.',
  version: 'This version cannot connect to the host.',
};

function receive(message) {
  switch (message.t) {
    case 'welcome':
      clearTimeout(handshakeTimer);
      model.code = '';
      if (typeof message.token === 'string') model.token = message.token;
      savePairing(model.token);
      model.connection = message.conn;
      model.host = typeof message.host === 'string' ? message.host : '';
      model.via = message.via === 'usb' ? 'USB' : 'Wi-Fi';
      model.retries = 0;
      model.rtt = -1;
      lastPong = performance.now();
      setStatus('ready', `Connected · ${model.via}`);
      clearInterval(pingTimer);
      pingTimer = setInterval(ping, 1000);
      ping();
      return;
    case 'denied':
      model.code = '';
      if (message.why === 'forgotten' || message.why === 'revoked') {
        model.token = '';
        savePairing('');
      }
      clearPresses(false);
      finishGestures(false);
      finishCc(false);
      forgetProject();
      stopSocket();
      setStatus('blocked', denied[message.why] ?? 'Connection refused. Check the host and pair again.');
      return;
    case 'kicked':
      savePairing('');
      clearPresses(false);
      finishGestures(false);
      finishCc(false);
      forgetProject();
      stopSocket();
      setStatus('blocked', 'Disconnected by the host');
      return;
  }

  if (!connected()) return;
  if (model.fresh && Number.isSafeInteger(message.g) && Number.isSafeInteger(model.project?.g) &&
      (message.g < model.project.g || (message.g !== model.project.g && message.t !== 'proj'))) return;
  if (!model.fresh && !['proj', 'pong', 'theme', 'toast'].includes(message.t)) return;

  switch (message.t) {
    case 'pong':
      if (Number.isFinite(message.c)) {
        lastPong = performance.now();
        model.rtt = Math.max(0, Math.round(lastPong - message.c));
        status.textContent = `Connected · ${model.via} · ${model.rtt} ms`;
      }
      return;
    case 'proj': {
      if (!Array.isArray(message.tracks)) return;
      const previous = model.project;
      const changed = previous && Number.isSafeInteger(message.g) &&
        Number.isSafeInteger(previous.g) && previous.g !== message.g;
      const trackChanged = previous?.you !== message.you;
      const accessChanged = previous?.access !== message.access;
      if (changed || trackChanged) clearPresses(!changed);
      if (changed || accessChanged || trackChanged) {
        finishCc(false);
        model.art = null;
        if (accessChanged) ccEditing = -1;
      }
      if (previous?.rev !== message.rev) model.art = null;
      if (changed || previous?.access !== message.access || (trackChanged && model.screen === 'Macros')) {
        finishGestures(false);
      }
      if (!model.fresh || changed) clearSnapshots();
      if (ccSelection && (message[ccSelection.key] === ccSelection.value ||
          (ccSelection.key === 'you' && !message.tracks.some(track => track.id === ccSelection.value)))) {
        ccSelection = undefined;
      }
      if (xySelection && (message[xySelection.key] === xySelection.value ||
          (xySelection.key === 'you' && !message.tracks.some(track => track.id === xySelection.value)))) {
        xySelection = undefined;
      }
      if (trackChanged) {
        clearXy();
        model.macros = null;
        model.lit.clear();
      }
      if (changed) {
        notice('Project changed. Controls now use the new project.');
      } else if (previous?.access === 'control' && message.access === 'play') {
        notice('Host permission changed to note playing only.');
      }
      if (previous?.access !== message.access ||
          (xyMotion?.kind === 'drag' && previous?.rev !== message.rev)) finishXy(false);
      model.project = message;
      model.fresh = true;
      if ((previous ? trackChanged : !model.screenPicked) && ['Keys', 'Pads'].includes(model.screen)) {
        const kind = track()?.kind;
        if (kind === 'inst' || kind === 'drum') selectScreen(kind === 'inst' ? 'Keys' : 'Pads');
      }
      break;
    }
    case 'tp':
      model.transport = message;
      break;
    case 'lit':
      model.lit = new Set(Array.isArray(message.n) ? message.n : []);
      break;
    case 'mix':
      model.mix = Array.isArray(message.ch) ? message : null;
      break;
    case 'ses':
      model.scene = Array.isArray(message.tr) ? message : null;
      break;
    case 'mac': {
      if (message.id !== model.project.you) return;
      const previous = macros();
      if (model.screen === 'Macros' && previous && (previous.di !== message.di || previous.pg !== message.pg)) {
        finishGestures(false);
      }
      model.macros = Array.isArray(message.k) ? message : null;
      break;
    }
    case 'art':
      if (model.screen !== 'CC' || !canControl() || ccSelection || message.id !== model.project.you) return;
      model.art = readArt(message);
      break;
    case 'xy': {
      if (model.screen !== 'XY' || !track() || message.id !== model.project.you || xySelection) return;
      const previous = model.xy;
      model.xy = message.x && message.y ? message : null;
      if (xyShape(previous) !== xyShape(model.xy)) finishXy(false);
      const point = [message.x?.v, message.y?.v].map(value => Number.isFinite(value) ? clampXy(value) : .5);
      if (xyMotion?.kind === 'return' && point.some((value, i) => value !== xyMotion.home[i])) finishXy(false);
      if (!xyMotion) xyPoint = point;
      xyRevision = model.project.rev;
      break;
    }
    case 'theme':
      applyTheme(message);
      break;
    case 'toast':
      if (typeof message.msg === 'string') notice(message.msg);
      return;
    default:
      return;
  }
  refresh();
}

const themeColors = {
  '--background': 'BgApp',
  '--panel': 'Panel',
  '--raised': 'SurfaceRaised',
  '--sunken': 'BgSunken',
  '--ink': 'TextPrimary',
  '--muted': 'TextMuted',
  '--border': 'Rule',
  '--accent': 'Accent',
  '--warning': 'Warning',
};
const themeRadii = ['card', 'field', 'cell'];
const validColor = value => typeof value === 'string' && /^#[0-9a-f]{6}$/i.test(value);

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

function applyTheme(message) {
  const root = document.documentElement;
  const theme = message?.th?.[message.on];
  root.dataset.theme = theme?.dark === false ? 'light' : 'dark';
  for (const property of [...Object.keys(themeColors), '--accent-ink']) root.style.removeProperty(property);
  for (const radius of themeRadii) {
    const property = `--radius-${radius}`;
    root.style.removeProperty(property);
    const value = theme?.r?.[radius];
    if (Number.isFinite(value) && value >= 0 && value <= 24) root.style.setProperty(property, `${value}px`);
  }
  const fallback = getComputedStyle(root);
  const palette = Object.fromEntries(Object.entries(themeColors).map(([property, key]) => {
    const color = theme?.c?.[key];
    return [property, validColor(color) ? color : fallback.getPropertyValue(property).trim()];
  }));
  const readable = (text, ...fills) => fills.every(fill => contrast(palette[text], palette[fill]) >= 4.5);
  if (readable('--ink', '--background', '--panel', '--raised', '--sunken') &&
      readable('--muted', '--background', '--panel') &&
      readable('--warning', '--background') &&
      readable('--accent', '--background', '--panel')) {
    const accent = palette['--accent'];
    const candidates = Array.isArray(message?.ink) ? message.ink.slice(0, 2).filter(validColor) : [];
    candidates.sort((a, b) => contrast(accent, b) - contrast(accent, a));
    const accentInk = candidates[0] && contrast(accent, candidates[0]) >= 4.5 ? candidates[0] :
      contrast(accent, '#000000') >= 4.5 ? '#000000' : '#ffffff';
    for (const [property, key] of Object.entries(themeColors)) {
      if (validColor(theme?.c?.[key])) root.style.setProperty(property, palette[property]);
    }
    if (validColor(theme?.c?.Accent)) root.style.setProperty('--accent-ink', accentInk);
  }
  document.querySelector('meta[name="theme-color"]')?.setAttribute('content',
    getComputedStyle(root).getPropertyValue('--background').trim());
}

function button(label, action) {
  const element = document.createElement('button');
  element.type = 'button';
  element.textContent = label;
  if (action) element.addEventListener('click', action);
  return element;
}

function node(type, text, className) {
  const element = document.createElement(type);
  if (text !== undefined) element.textContent = text;
  if (className) element.className = className;
  return element;
}

function selectScreen(screen) {
  if (screen !== model.screen) {
    clearPresses(true);
    clearXy();
    finishGestures(true);
    if (model.screen === 'CC') {
      finishCc(true);
      model.art = null;
      ccSelection = undefined;
      ccEditing = -1;
      showArt = false;
    }
    model.screen = screen;
  }
  const macro = macros();
  send({ t: 'sub', s: screen, i: macro?.di ?? 0, id: macro?.id ?? 0 });
  refresh();
}

// Transport position, tap window and section endpoints follow BigTransport.svelte.
function updateTransport(project) {
  const tp = model.transport;
  const enabled = canControl();
  if (!enabled) taps = [];
  for (const control of document.querySelectorAll('[data-transport]')) {
    const t = control.dataset.transport;
    control.disabled = !enabled || (t === 'undo' && !tp?.can);
    if (t !== 'stop' && t !== 'undo') control.setAttribute('aria-pressed', String(Boolean(tp?.[t])));
  }
  byId('tap-tempo').disabled = !enabled;
  byId('tempo').textContent = Number.isFinite(tp?.bpm) ? `${tp.bpm.toFixed(1)} BPM` : 'Transport';
  const beat = Math.max(0, tp?.pos ?? 0);
  byId('position').textContent = `${Math.floor(beat / 4) + 1}.${Math.floor(beat % 4) + 1}.${Math.floor(beat * 4 % 4) + 1}`;

  const sections = Array.isArray(project?.sections) ? project.sections : [];
  const key = JSON.stringify([project?.g, sections]);
  const list = byId('sections');
  if (sectionKey !== key) {
    sectionKey = key;
    taps = [];
    byId('song-sections').hidden = !sections.length;
    list.replaceChildren(...sections.map(([name, start], index) => {
      const end = sections[index + 1]?.[1] ?? start + 16;
      const section = button(name || `Section ${index + 1}`);
      const loop = () => {
        if (section.getAttribute('aria-pressed') === 'true') return edit({ t:'loop', on:false });
        return edit({ t:'loopRange', v:start, v2:end, on:true });
      };
      bindTapHold(section, () => edit({ t:'seek', v:start }), loop, 450);
      section.setAttribute('aria-keyshortcuts', 'Shift+Enter');
      section.addEventListener('keydown', event => {
        if (event.shiftKey && event.key === 'Enter') {
          event.preventDefault();
          if (!event.repeat) loop();
        }
      });
      return section;
    }));
  }
  sections.forEach(([, start], i) => {
    const element = list.children[i];
    const next = sections[i + 1]?.[1];
    const looping = tp?.loop && Math.abs(tp.ls - start) < .01 && Math.abs(tp.le - (next ?? start + 16)) < .01;
    element.disabled = !enabled;
    element.setAttribute('aria-current', String(beat >= start && (next === undefined || beat < next)));
    element.setAttribute('aria-pressed', String(Boolean(looping)));
  });
}

function refresh() {
  const project = model.project;
  const current = track();
  const items = (project?.tracks ?? []).filter(playable);
  const key = JSON.stringify(items.map(({ id, name }) => [id, name]));
  if (trackKey !== key) {
    trackKey = key;
    tracks.replaceChildren(...items.map(({ id, name }) => new Option(name, id)));
  }
  tracks.value = current?.id ?? '';
  tracks.disabled = !live() || !items.length || Boolean(xySelection || ccSelection);
  byId('follow').checked = project?.follow === true;
  byId('follow').disabled = !live() || Boolean(xySelection || ccSelection);
  const workspace = byId('workspace');
  workspace.hidden = !project;
  workspace.inert = !live();
  workspace.setAttribute('aria-busy', String(!live()));
  for (const tab of document.querySelectorAll('#tabs button')) {
    tab.disabled = !live();
    tab.setAttribute('aria-pressed', String(tab.dataset.screen === model.screen));
  }
  updateTransport(project);
  if (!live()) return;

  const mixShape = model.mix?.ch.map(row => row[0]);
  const sceneShape = model.scene?.tr.map(row => [row.id, row.c?.length, row.k?.length]);
  const macro = macros();
  const view = model.screen;
  const shape = view === 'Mixer' ? [mixShape, Boolean(model.mix?.m), project.tracks] :
    view === 'Scenes' ? [sceneShape, model.scene?.n, items] :
    view === 'Macros' ? [macro?.id, macro?.di, macro?.pg, macro?.k.map(knob => knob.n), macro?.devs, macro?.pgs] :
    view === 'XY' ? [current?.id, xyShape(model.xy)] :
    view === 'CC' ? [current?.id, current?.kind, ccSelection, ccEditing, showArt, showArt && model.art] :
    [current?.id, current?.pads, model.octave];
  const nextKey = JSON.stringify([view, shape, canControl()]);
  if (surfaceKey !== nextKey) {
    surfaceKey = nextKey;
    clearTapPresses();
    const focusKey = surface.contains(document.activeElement) && document.activeElement.dataset.ccFocus;
    surface.replaceChildren();
    if (view === 'Mixer') buildMixer();
    else if (view === 'Scenes') buildScenes();
    else if (view === 'Macros') buildMacros();
    else if (view === 'XY') buildXy();
    else if (view === 'CC') {
      buildCc();
      if (focusKey) {
        [...surface.querySelectorAll('[data-cc-focus]')]
          .find(control => control.dataset.ccFocus === focusKey)?.focus({ preventScroll: true });
      }
    }
    else buildNotes(view, current);
  }
  updateSurface();
  updateLights();
}

function buildNotes(view, current) {
  const heading = node('div', undefined, 'section-bar');
  heading.append(node('h2', view));
  surface.append(heading);
  if (!current || current.kind === 'audio') {
    surface.append(node('p', 'Select an instrument or drum track to play notes.', 'empty'));
    return;
  }
  const noteGrid = node('div', undefined, view === 'Keys' ? 'grid keys' : 'grid');
  const data = view === 'Pads' && current.pads?.length ? current.pads : Array.from({
    length: view === 'Keys' ? 12 : 16,
  }, (_, i) => {
    const pitch = view === 'Keys' ? 12 * (model.octave + 1) + i : 36 + i;
    return [pitch, view === 'Keys' ? title(pitch) : String(i + 1)];
  });
  if (view === 'Keys') {
    const octave = delta => {
      clearPresses(true);
      model.octave = Math.max(0, Math.min(8, model.octave + delta));
      refresh();
    };
    const down = button('−', () => octave(-1));
    down.setAttribute('aria-label', 'Octave down');
    const up = button('+', () => octave(1));
    up.setAttribute('aria-label', 'Octave up');
    heading.append(down, node('span', String(model.octave)), up);
  }
  for (const [pitch, label] of data) {
    if (!isPitch(pitch)) continue;
    const pad = button(label);
    pad.className = `note${view === 'Keys' && noteNames[pitch % 12].includes('♯') ? ' black' : ''}`;
    pad.dataset.pitch = pitch;
    pad.addEventListener('pointerdown', event => {
      if (event.button !== 0) return;
      event.preventDefault();
      try { pad.setPointerCapture(event.pointerId); } catch { /* Pointer may already be released. */ }
      noteOn(`p${event.pointerId}`, pitch);
    });
    pad.addEventListener('lostpointercapture', event => noteOff(`p${event.pointerId}`));
    pad.addEventListener('keydown', event => {
      if (event.code !== 'Space' && event.code !== 'Enter') return;
      event.preventDefault();
      if (!event.repeat) noteOn(`k${event.code}`, pitch);
    });
    pad.addEventListener('click', event => {
      if (event.detail !== 0) return;
      noteOn('activation', pitch);
      noteOff('activation');
    });
    noteGrid.append(pad);
  }
  surface.append(noteGrid);
}

function updateLights() {
  const held = heldPitches();
  for (const pad of surface.querySelectorAll('[data-pitch]')) {
    const pitch = Number(pad.dataset.pitch);
    pad.classList.toggle('held', held.includes(pitch));
    pad.classList.toggle('lit', model.lit.has(pitch));
  }
}

function restoreCcSliders() {
  try {
    const saved = JSON.parse(localStorage.getItem(ccStorage));
    if (Array.isArray(saved) && saved.every(s => s && typeof s.name === 'string' &&
        s.name.trim() && s.name.length <= 32 && ccControllers.includes(s.cc) &&
        Number.isInteger(s.channel) && s.channel >= 1 && s.channel <= 16 && isPitch(s.value))) {
      return saved.map(({ name, cc, channel, value }) => ({ name, cc, channel, value: pedal(cc) ? 0 : value }));
    }
  } catch { /* Storage may be unavailable. */ }
  return [
    { name: 'Modulation', cc: 1, channel: 1, value: 0 },
    { name: 'Expression', cc: 11, channel: 1, value: 127 },
  ];
}

function saveCcSliders() {
  try {
    localStorage.setItem(ccStorage, JSON.stringify(ccSliders.map(slider =>
      pedal(slider.cc) ? { ...slider, value: 0 } : slider)));
  } catch { /* The bank remains usable on this page. */ }
}

function syncPedal(cc, channel, value) {
  for (const [index, slider] of ccSliders.entries()) {
    if (slider.cc !== cc || slider.channel !== channel) continue;
    slider.value = value;
    const input = byId(`cc-${index}`);
    if (input) {
      input.value = value;
      input.nextElementSibling.value = value;
    }
  }
}

function finishCc(release) {
  ccPointer = undefined;
  for (const message of ccPedals.values()) {
    if (release) edit({ ...message, value: 0 });
    syncPedal(message.cc, message.channel, 0);
  }
  ccPedals.clear();
}

function awaitCcSelection(key, value) {
  ccSelection = { key, value };
  model.art = null;
  refresh();
}

function readArt(message) {
  if (!Array.isArray(message.maps)) return null;
  const known = new Set(model.project.tracks.filter(row => ['inst', 'drum'].includes(row.kind)).map(row => row.id));
  const maps = message.maps.filter(map => map && known.has(map.id) &&
    typeof map.track === 'string' && typeof map.name === 'string');
  if (!Array.isArray(message.items) || !maps.some(map => map.id === message.id)) return { maps };
  const items = message.items.filter(item => item && Number.isSafeInteger(item.id) && item.id > 0 &&
    typeof item.name === 'string');
  const count = Number.isSafeInteger(message.count) && message.count > 0 ? message.count : 0;
  const current = Number.isSafeInteger(message.current) && message.current >= -1 ? message.current : undefined;
  const revision = typeof message.revision === 'string' && message.revision.trim() ? message.revision : '';
  return { id: message.id, maps, items, count, current, revision };
}

function buildArt() {
  const state = model.art;
  if (!state?.maps.length) {
    surface.append(node('p', state ? 'Load an articulation map on an instrument track in NDMS.' :
      'Waiting for articulation maps…', 'empty'));
    return;
  }
  const label = node('label', 'Track and articulation map', 'art-track');
  const select = node('select');
  select.dataset.ccFocus = 'art-track';
  const placeholder = new Option('Choose a loaded map', '');
  placeholder.disabled = true;
  select.append(placeholder, ...state.maps.map(map =>
    new Option(`${map.track} · ${map.name || 'Untitled map'}`, map.id)));
  select.value = state.maps.some(map => map.id === model.project.you) ? model.project.you : '';
  select.addEventListener('change', () => {
    if (select.isConnected && canControl()) selectTrack(Number(select.value));
  });
  label.append(select);
  surface.append(label);
  if (!state.items) return;

  const { id, count, current, revision, items } = state;
  const selection = node('p', count ? `${count} ${count === 1 ? 'note' : 'notes'} selected${current === -1 ? ' · Mixed' : ''}` :
    'Select notes on this track in the piano roll.', 'empty');
  selection.setAttribute('aria-live', 'polite');
  const choices = node('div', undefined, 'art-choices');
  const choice = (index, name) => {
    const control = button(name, () => {
      if (control.isConnected && !control.disabled && model.art?.revision === revision && model.project.you === id) {
        edit({ t: 'art', id, i: index, s: revision });
      }
    });
    control.dataset.ccFocus = `art-${index}`;
    control.disabled = !count || !revision || (index === 0 && current === 0);
    return control;
  };
  for (const item of items) {
    const control = choice(item.id, item.name || `Articulation ${item.id}`);
    control.setAttribute('aria-pressed', String(Boolean(count && current === item.id)));
    if (typeof item.color === 'string' && /^#[0-9a-f]{6}([0-9a-f]{2})?$/i.test(item.color)) {
      const swatch = node('span', undefined, 'art-swatch');
      swatch.setAttribute('aria-hidden', 'true');
      swatch.style.backgroundColor = item.color;
      control.prepend(swatch);
    }
    if (item.default === true) control.append(node('small', 'Default'));
    choices.append(control);
  }
  choices.append(choice(0, 'Clear assignment'));
  surface.append(selection, choices);
}

function buildCcEditor() {
  const existing = ccSliders[ccEditing];
  const form = node('form', undefined, 'cc-form');
  const name = node('input');
  name.maxLength = 32;
  name.value = existing?.name ?? '';
  const controller = node('select');
  controller.append(...ccControllers.map(cc => new Option(`CC ${cc}`, cc)));
  controller.value = existing?.cc ?? ccControllers.find(cc => cc > 0 && !ccSliders.some(s => s.cc === cc)) ?? 1;
  name.placeholder = `CC ${controller.value}`;
  controller.addEventListener('change', () => { name.placeholder = `CC ${controller.value}`; });
  const channel = node('select');
  channel.append(...Array.from({ length: 16 }, (_, i) => new Option(i + 1)));
  channel.value = existing?.channel ?? 1;
  for (const [title, input] of [['Name', name], ['Controller', controller], ['Channel', channel]]) {
    const label = node('label', title);
    label.append(input);
    form.append(label);
  }
  const done = () => {
    if (!form.isConnected) return;
    const focusKey = ccSliders[ccEditing] ? `edit-${ccEditing}` : 'add';
    ccEditing = -1;
    refresh();
    surface.querySelector(`[data-cc-focus="${focusKey}"]`)?.focus();
  };
  const footer = node('footer');
  if (existing) footer.append(button('Remove', () => {
    if (!form.isConnected || !canControl()) return;
    ccSliders.splice(ccEditing, 1);
    saveCcSliders();
    done();
  }));
  const save = button('Save');
  save.type = 'submit';
  save.className = 'primary';
  footer.append(button('Cancel', done), save);
  form.append(footer);
  form.addEventListener('submit', event => {
    event.preventDefault();
    if (!form.isConnected || !canControl()) return;
    const cc = Number(controller.value);
    const ch = Number(channel.value);
    if (!ccControllers.includes(cc) || !Number.isInteger(ch) || ch < 1 || ch > 16) return;
    ccSliders[ccEditing] = {
      name: name.value.trim() || `CC ${cc}`, cc, channel: ch,
      value: existing?.cc === cc && existing.channel === ch ? existing.value : 0,
    };
    saveCcSliders();
    done();
  });
  surface.append(form);
}

function buildCc() {
  if (!canControl()) {
    surface.append(node('p', 'Enable full control in NDMS to send MIDI CC.', 'empty'));
    return;
  }
  if (ccEditing >= 0) {
    buildCcEditor();
    return;
  }
  const nav = node('nav', undefined, 'cc-modes');
  nav.setAttribute('aria-label', 'MIDI controls');
  for (const [art, title] of [[false, 'CC sliders'], [true, 'Articulations']]) {
    const tab = button(title, () => {
      if (showArt === art) return;
      finishCc(true);
      showArt = art;
      refresh();
    });
    tab.dataset.ccFocus = title;
    tab.setAttribute('aria-pressed', String(showArt === art));
    nav.append(tab);
  }
  surface.append(nav);
  if (showArt) {
    buildArt();
    return;
  }
  if (track()?.kind === 'audio') {
    surface.append(node('p', 'Select an instrument or drum track to send MIDI CC.', 'empty'));
    return;
  }
  const editSlider = index => {
    finishCc(true);
    ccEditing = index;
    refresh();
    surface.querySelector('.cc-form input')?.focus();
  };
  const bank = node('div', undefined, 'cc-bank');
  const id = model.project.you;
  for (const [index, slider] of ccSliders.entries()) {
    const tile = node('div', undefined, 'cc-tile');
    const settings = button(slider.name, () => editSlider(index));
    settings.dataset.ccFocus = `edit-${index}`;
    settings.setAttribute('aria-label', `Edit ${slider.name}`);
    settings.append(node('small', `CC ${slider.cc} · Ch ${slider.channel}`));
    const input = node('input');
    input.id = `cc-${index}`;
    input.type = 'range';
    input.min = 0;
    input.max = 127;
    input.value = slider.value;
    input.disabled = !midiTrack() || Boolean(ccSelection);
    input.setAttribute('aria-label', slider.name);
    input.setAttribute('aria-orientation', 'vertical');
    const output = node('output', String(slider.value));
    output.htmlFor.add(input.id);
    input.addEventListener('pointerdown', event => {
      if (event.button !== 0 || ccPointer || input.disabled) {
        event.preventDefault();
        return;
      }
      ccPointer = { id: event.pointerId, input };
    });
    input.addEventListener('lostpointercapture', event => {
      if (ccPointer?.id === event.pointerId) finishCc(true);
    });
    input.addEventListener('input', () => {
      const value = input.valueAsNumber;
      const message = { t: 'cc', id, cc: slider.cc, channel: slider.channel, value };
      if (!input.isConnected || input.disabled || document.hidden || model.project.you !== id ||
          (ccPointer && ccPointer.input !== input) || !isPitch(value) || !edit(message)) {
        input.value = slider.value;
        return;
      }
      if (pedal(slider.cc)) {
        const key = `${slider.channel}:${slider.cc}`;
        if (value >= 64) ccPedals.set(key, message);
        else ccPedals.delete(key);
        syncPedal(slider.cc, slider.channel, value);
      } else {
        slider.value = value;
        output.value = value;
      }
    });
    input.addEventListener('change', saveCcSliders);
    tile.append(settings, input, output);
    bank.append(tile);
  }
  const add = button('+ Add slider', () => editSlider(ccSliders.length));
  add.dataset.ccFocus = 'add';
  add.className = 'cc-add';
  bank.append(add);
  surface.append(bank);
}

function makeRange(label, minimum, maximum, message) {
  const holder = node('label', label);
  const input = document.createElement('input');
  input.type = 'range';
  input.min = minimum;
  input.max = maximum;
  input.step = '.01';
  input.disabled = !canControl();
  const sendPhase = ph => !input.disabled && (message.t !== 'mac' || input.isConnected) &&
    edit({ ...message, v: Number(input.value), ph });
  input.addEventListener('pointerdown', event => {
    if (event.button !== 0 || !sendPhase(1)) return;
    gestures.set(event.pointerId, { input, sendPhase });
  });
  input.addEventListener('input', () => {
    if ([...gestures.values()].some(gesture => gesture.input === input)) {
      sendPhase(0);
    } else if (sendPhase(1)) {
      sendPhase(2);
    }
  });
  holder.append(input);
  return [holder, input];
}

function finishGesture(pointer, release) {
  const gesture = gestures.get(pointer);
  if (!gesture) return;
  gestures.delete(pointer);
  if (release) gesture.sendPhase(2);
}

function finishGestures(release) {
  clearTapPresses();
  for (const pointer of gestures.keys()) finishGesture(pointer, release);
  finishXy(release);
}

function syncRange(input, value) {
  if (input && Number.isFinite(value) && ![...gestures.values()].some(g => g.input === input)) {
    input.value = value;
  }
}

const clampXy = value => Math.min(1, Math.max(0, value));
const xyShape = xy => JSON.stringify([xy?.ok, ...[xy?.x, xy?.y].map(axis =>
  [axis?.n, axis?.d, axis?.map])]);
const xyReady = () => model.xy?.ok === true && xyRevision === model.project?.rev;
const canMoveXy = () => canControl() && model.screen === 'XY' && !xySelection && xyReady();

function clearXy() {
  finishXy(false);
  model.xy = null;
  xyRevision = undefined;
  xyPoint = [.5, .5];
}

function awaitXySelection(key, value) {
  if (model.screen !== 'XY') return;
  xySelection = { key, value };
  clearXy();
  refresh();
}

function editXy(phase, [x, y], axis) {
  return canMoveXy() && edit({ t: 'xy', v: x, v2: y, ph: phase, s: 'xy', i: axis });
}

function finishXy(release, glide = false) {
  const motion = xyMotion;
  if (!motion) return;
  xyMotion = undefined;
  if (motion.kind === 'drag' && release) {
    const hold = xyHold || motion.axis !== 0;
    editXy(2, hold ? xyPoint : motion.home, motion.axis);
    if (!hold) {
      if (glide) {
        const animation = { kind: 'return', home: motion.home };
        xyMotion = animation;
        const step = () => {
          if (xyMotion !== animation) return;
          xyPoint = xyPoint.map((value, i) => value + (animation.home[i] - value) * .2);
          if (xyPoint.reduce((distance, value, i) => distance + Math.abs(animation.home[i] - value), 0) < .003) {
            xyPoint = animation.home;
            xyMotion = undefined;
          } else {
            requestAnimationFrame(step);
          }
          updateXy();
        };
        requestAnimationFrame(step);
      } else {
        xyPoint = motion.home;
      }
    }
  }
  updateXy();
}

function startXy(event, point, axis) {
  if (event.button !== 0 || xyMotion?.kind === 'drag' || point.some(value => !Number.isFinite(value)) ||
      !editXy(1, point, axis)) return false;
  xyMotion = {
    kind: 'drag', pointer: event.pointerId, axis,
    home: xyMotion?.kind === 'return' ? xyMotion.home : xyPoint, lastSend: performance.now(),
  };
  xyPoint = point;
  updateXy();
  return true;
}

function moveXy(point) {
  if (point.some(value => !Number.isFinite(value))) return;
  xyPoint = point;
  const now = performance.now();
  if (now - xyMotion.lastSend >= 30) {
    xyMotion.lastSend = now;
    editXy(0, point, xyMotion.axis);
  }
  updateXy();
}

function buildXy() {
  const layout = node('div', undefined, 'xy-layout');
  const pad = node('div', undefined, 'xy-pad');
  pad.setAttribute('role', 'img');
  pad.setAttribute('aria-label', 'XY pad');
  const dot = node('span', undefined, 'xy-dot');
  dot.setAttribute('aria-hidden', 'true');
  pad.append(dot);
  const pointAt = event => {
    const box = pad.getBoundingClientRect();
    return [clampXy((event.clientX - box.left) / box.width), clampXy(1 - (event.clientY - box.top) / box.height)];
  };
  const lost = event => {
    if (xyMotion?.pointer === event.pointerId) finishXy(true, true);
  };
  pad.addEventListener('pointerdown', event => {
    if (!pad.isConnected || !canMoveXy() || !startXy(event, pointAt(event), 0)) return;
    event.preventDefault();
    try { pad.setPointerCapture(event.pointerId); } catch { /* Pointer may already be released. */ }
  });
  pad.addEventListener('pointermove', event => {
    if (xyMotion?.pointer === event.pointerId && xyMotion.axis === 0 && pad.isConnected) moveXy(pointAt(event));
  });
  pad.addEventListener('lostpointercapture', lost);

  const panel = node('div', undefined, 'xy-panel');
  for (const [index, name] of ['X', 'Y'].entries()) {
    const axis = index + 1;
    const knob = index ? model.xy?.y : model.xy?.x;
    const row = node('label', undefined, 'xy-axis');
    const label = knob?.map ?? knob?.n;
    const value = node('span', undefined, 'xy-value');
    const input = node('input');
    input.type = 'range';
    input.min = '0';
    input.max = '100';
    input.step = '1';
    input.dataset.xyAxis = index;
    const axisName = label ? `${name} · ${label}` : name;
    input.setAttribute('aria-label', axisName);
    input.addEventListener('pointerdown', event => {
      if (!input.isConnected || !startXy(event, xyPoint, axis)) event.preventDefault();
    });
    input.addEventListener('lostpointercapture', lost);
    input.addEventListener('input', () => {
      if (!input.isConnected) return;
      if (!canMoveXy()) return updateXy();
      const point = [...xyPoint];
      point[index] = Number(input.value) / 100;
      if (xyMotion?.kind === 'drag') {
        if (xyMotion.axis === axis) moveXy(point);
      } else if (editXy(1, point, axis) && editXy(2, point, axis)) {
        xyMotion = undefined;
        xyPoint = point;
      }
      updateXy();
    });
    row.append(node('span', axisName), value, input);
    if (knob?.d) row.append(node('small', knob.d));
    panel.append(row);
  }

  const modes = node('div', undefined, 'xy-modes');
  for (const [label, hold] of [['Hold', true], ['Return', false]]) {
    const mode = button(label, () => {
      if (!canMoveXy() || xyMotion?.kind === 'drag') return;
      xyHold = hold;
      updateXy();
    });
    mode.dataset.xyHold = String(hold);
    modes.append(mode);
  }
  const help = node('p', undefined, 'empty xy-help');
  panel.append(modes, help);
  layout.append(pad, panel);
  surface.append(layout);
}

function updateXy() {
  const pad = surface.querySelector('.xy-pad');
  if (!pad) return;
  const enabled = Boolean(canMoveXy());
  pad.style.setProperty('--x', `${100 * xyPoint[0]}%`);
  pad.style.setProperty('--y', `${100 * (1 - xyPoint[1])}%`);
  const color = track()?.color;
  pad.style.setProperty('--xy-color', validColor(color) ? color : 'var(--accent)');
  pad.classList.toggle('moving', xyMotion?.kind === 'drag');
  pad.classList.toggle('unavailable', !enabled);

  for (const input of surface.querySelectorAll('[data-xy-axis]')) {
    const index = Number(input.dataset.xyAxis);
    const knob = index ? model.xy?.y : model.xy?.x;
    const value = xyPoint[index];
    const text = !xyMotion && value === knob?.v && knob.txt ? knob.txt : `${Math.round(value * 100)}%`;
    input.disabled = !canControl() || model.xy?.ok !== true;
    input.setAttribute('aria-disabled', String(!enabled));
    input.value = String(Math.round(value * 100));
    input.setAttribute('aria-valuetext', text);
    input.closest('label').querySelector('.xy-value').textContent = text;
  }
  for (const mode of surface.querySelectorAll('[data-xy-hold]')) {
    mode.disabled = !canControl() || model.xy?.ok !== true || xyMotion?.kind === 'drag';
    mode.setAttribute('aria-disabled', String(!enabled || xyMotion?.kind === 'drag'));
    mode.setAttribute('aria-pressed', String(xyHold === (mode.dataset.xyHold === 'true')));
  }
  surface.querySelector('.xy-help').textContent = !model.xy || xyRevision !== model.project?.rev ? 'Waiting for XY controls…'
    : !model.xy.ok ? 'This track has no Auto Filter or Nota Flux XY controls.'
    : !enabled ? 'The host allows this device to play notes only.'
    : xyHold ? 'The pad previews while you drag and applies the point on release.'
    : 'The pad previews while you drag and returns to its starting point on release.';
}

function mixReadout(name) {
  const readout = node('div', undefined, 'mix-readout');
  for (const channel of ['left', 'right']) {
    const peak = node('meter');
    peak.setAttribute('aria-label', `${name} ${channel} peak`);
    readout.append(peak);
  }
  readout.append(node('span', undefined, 'held'));
  return readout;
}

function syncReadout(row, left, right, owner, connection) {
  const [l, r] = row.querySelectorAll('meter');
  l.value = Number.isFinite(left) ? left : 0;
  r.value = Number.isFinite(right) ? right : 0;
  const held = row.querySelector('.held');
  const busy = Boolean(connection && connection !== model.connection);
  const volume = row.querySelector('#master-volume, [data-kind="vol"]');
  volume.disabled = busy || !canControl();
  if (busy) {
    for (const [pointer, gesture] of gestures) {
      if (gesture.input === volume) finishGesture(pointer, false);
    }
  }
  const label = busy && owner ? `${owner} has it` : '';
  if (held.textContent !== label) held.textContent = label;
}

function buildMixer() {
  surface.append(node('h2', 'Mixer'));
  if (!model.mix) {
    surface.append(node('p', 'Waiting for mixer state.', 'empty'));
    return;
  }
  if (model.mix.m) {
    const group = node('div', undefined, 'mix-row');
    const [label, fader] = makeRange('Master', 0, 1.5, { t: 'mvol' });
    fader.id = 'master-volume';
    const undo = button('Undo', () => edit({ t: 'undo' }));
    undo.disabled = !canControl();
    group.append(label, undo, mixReadout('Master'));
    surface.append(group);
  }
  for (const [id] of model.mix.ch) {
    const row = node('div', undefined, 'mix-row');
    row.dataset.mix = id;
    const track = model.project.tracks.find(item => item.id === id);
    const name = track?.name ?? `Track ${id}`;
    const [volume, fader] = makeRange('Level', 0, 1.5, { t: 'vol', id });
    const [pan, slider] = makeRange('Pan', -1, 1, { t: 'pan', id });
    fader.dataset.kind = 'vol';
    slider.dataset.kind = 'pan';
    const toggles = node('div', undefined, 'mix-actions');
    for (const action of ['mute', 'solo', 'arm']) {
      if (action === 'arm' && !(track && playable(track))) continue;
      const toggle = button(action[0].toUpperCase() + action.slice(1), () => {
        edit({ t: action, id, on: toggle.getAttribute('aria-pressed') !== 'true' });
      });
      toggle.dataset.kind = action;
      toggle.disabled = !canControl();
      toggles.append(toggle);
    }
    row.append(node('strong', name), volume, pan, mixReadout(name), toggles);
    surface.append(row);
  }
}

function clearTapPresses() {
  for (const press of tapPresses.values()) clearTimeout(press.timer);
  tapPresses.clear();
}

function bindTapHold(control, tap, hold, holdMs = 500) {
  const available = () => control.isConnected && !control.disabled && canControl();
  const active = press => available() && press.socket === model.socket && press.g === model.project?.g;
  const forPointer = event => {
    const press = tapPresses.get(event.pointerId);
    if (press?.control === control) return press;
  };
  const cancel = event => {
    const press = forPointer(event);
    if (!press) return;
    clearTimeout(press.timer);
    tapPresses.delete(event.pointerId);
  };
  const near = (press, event) => Math.hypot(event.clientX - press.x, event.clientY - press.y) <= 10;

  control.classList.add('tap-hold');
  control.addEventListener('pointerdown', event => {
    if (event.button !== 0 || !available() || tapPresses.has(event.pointerId)) return;
    const press = {
      control, socket: model.socket, g: model.project?.g, x: event.clientX, y: event.clientY,
    };
    tapPresses.set(event.pointerId, press);
    if (hold) {
      press.timer = setTimeout(() => {
        if (!active(press) || hold()) cancel(event);
      }, holdMs);
    }
  });
  control.addEventListener('pointermove', event => {
    const press = forPointer(event);
    if (press && !near(press, event)) cancel(event);
  });
  control.addEventListener('pointerup', event => {
    const press = forPointer(event);
    if (!press) return;
    cancel(event);
    const { left, right, top, bottom } = control.getBoundingClientRect();
    const { clientX: x, clientY: y } = event;
    if (active(press) && near(press, event) && x >= left && x <= right && y >= top && y <= bottom) tap();
  });
  for (const type of ['pointerleave', 'pointercancel', 'lostpointercapture']) {
    control.addEventListener(type, cancel);
  }
  control.addEventListener('click', event => {
    // Pointer releases already act above. Keyboard and assistive activation use a plain click.
    if (event.detail === 0 && available()) tap();
  });
}

const slotLabels = ['Empty', 'Ready', 'Queued', 'Playing', 'Recording', 'Recording'];
const slotQueued = (entry, i) => entry?.w === i || entry?.c?.[i]?.[0] === 2;
const sceneQueued = i => model.scene?.q?.includes(i) ??
  model.scene?.tr.some(row => row.c?.[i]?.[0] === 2);

function sceneButton(label, action, queued, cancel) {
  const control = button(label);
  control.disabled = !canControl();
  bindTapHold(control, () => edit(action), queued && (() => {
    if (!queued()) return false;
    edit(cancel);
    return true;
  }));
  return control;
}

function buildScenes() {
  const bar = node('div', undefined, 'section-bar');
  bar.append(node('h2', 'Scenes'), sceneButton('Stop clips', { t: 'stopAll' }));
  surface.append(bar);
  const session = model.scene;
  if (!session || !session.n) {
    surface.append(node('p', 'No scenes from the host.', 'empty'));
    return;
  }
  const names = new Map((model.project?.tracks ?? []).filter(playable).map(item => [item.id, item.name]));
  const rows = session.tr.filter(entry => names.has(entry.id));
  for (let i = 0; i < session.n; i++) {
    const row = node('div', undefined, 'scene-row');
    const launch = sceneButton(`Scene ${i + 1}`, { t: 'scene', i },
      () => sceneQueued(i), { t: 'cancelScene', i });
    launch.dataset.scene = i;
    row.append(launch);
    for (const { id, c } of rows) {
      if (!c?.[i]) continue;
      const slot = sceneButton('', { t: 'launch', id, i },
        () => slotQueued(model.scene?.tr.find(entry => entry.id === id), i), { t: 'cancel', id, i });
      slot.dataset.slot = id;
      slot.dataset.row = i;
      row.append(slot);
    }
    surface.append(row);
  }
  const stops = node('div', undefined, 'scene-row');
  for (const { id } of rows) {
    stops.append(sceneButton(`Stop ${names.get(id)}`, { t: 'stopSlot', id }));
  }
  surface.append(stops);
}

function buildMacros() {
  surface.append(node('h2', 'Macros'));
  const macro = macros();
  if (!macro || !macro.k.length) {
    surface.append(node('p', 'No macro controls on this track.', 'empty'));
    return;
  }
  const row = node('div', undefined, 'section-bar');
  const device = document.createElement('select');
  device.setAttribute('aria-label', 'Macro device');
  device.disabled = !canControl();
  for (const [index, name] of (macro.devs ?? []).entries()) device.add(new Option(name, index));
  device.value = macro.di;
  device.addEventListener('change', () => {
    if (device.isConnected) edit({ t: 'nav', s: 'deviceAt', i: Number(device.value) });
  });
  row.append(device);
  if (macro.pgs?.length) {
    const page = document.createElement('select');
    page.setAttribute('aria-label', 'Macro page');
    page.disabled = !canControl();
    for (const [index, name] of macro.pgs.entries()) page.add(new Option(name, index));
    page.value = macro.pg;
    page.addEventListener('change', () => {
      if (page.isConnected) edit({ t: 'nav', s: 'pageAt', i: Number(page.value) });
    });
    row.append(page);
  }
  surface.append(row);
  for (const [i, knob] of macro.k.entries()) {
    if (!knob.n) continue;
    const row = node('div', undefined, 'macro-row');
    const [label, range] = makeRange(knob.n, 0, 1, {
      t: 'mac', id: macro.id, di: macro.di, pg: macro.pg ?? 0, i,
    });
    range.dataset.macro = i;
    row.append(label, node('output'));
    surface.append(row);
  }
}

function updateSurface() {
  if (model.screen === 'Mixer' && model.mix) {
    const master = byId('master-volume');
    if (master) {
      const [value, left, right, owner, connection] = model.mix.m;
      syncReadout(master.closest('.mix-row'), left, right, owner, connection);
      syncRange(master, value);
    }
    for (const row of surface.querySelectorAll('[data-mix]')) {
      const found = model.mix.ch.find(record => record[0] === Number(row.dataset.mix));
      if (!found) continue;
      syncReadout(row, found[6], found[7], found[8], found[9]);
      for (const [index, kind] of ['vol', 'pan', 'mute', 'solo', 'arm'].entries()) {
        const control = row.querySelector(`[data-kind="${kind}"]`);
        if (index < 2) syncRange(control, found[index + 1]);
        else control?.setAttribute('aria-pressed', String(Boolean(found[index + 1])));
      }
    }
  } else if (model.screen === 'Scenes' && model.scene) {
    for (const launch of surface.querySelectorAll('[data-scene]')) {
      const index = Number(launch.dataset.scene);
      const queued = sceneQueued(index);
      launch.setAttribute('aria-pressed', String(Boolean(queued)));
      launch.title = queued ? 'Hold to cancel' : '';
    }
    for (const slot of surface.querySelectorAll('[data-slot]')) {
      const id = Number(slot.dataset.slot);
      const index = Number(slot.dataset.row);
      const entry = model.scene.tr.find(row => row.id === id);
      const state = entry?.c?.[index]?.[0] ?? 0;
      const queued = slotQueued(entry, index);
      const label = queued ? 'Queued' : slotLabels[state] ?? 'Empty';
      const name = model.project?.tracks.find(item => item.id === id)?.name ?? `Track ${id}`;
      slot.textContent = `${name} · ${label}`;
      slot.disabled = !canControl() || !state;
      slot.setAttribute('aria-pressed', String(queued || state >= 2));
      slot.title = queued ? 'Hold to cancel' : '';
    }
  } else if (model.screen === 'XY') {
    updateXy();
  } else if (model.screen === 'Macros') {
    const macro = macros();
    for (const control of surface.querySelectorAll('[data-macro]')) {
      const knob = macro.k[Number(control.dataset.macro)];
      syncRange(control, knob.v);
      control.closest('.macro-row').querySelector('output').textContent = knob.txt ?? '';
    }
  }
}

byId('pair-form').addEventListener('submit', event => {
  event.preventDefault();
  const field = byId('code');
  const code = field.value.trim();
  field.value = '';
  if (/^[0-9]{4}$/.test(code)) {
    forgetProject();
    model.code = code;
    connect();
  }
});
byId('rejoin').addEventListener('click', connect);
byId('leave').addEventListener('click', () => {
  clearPresses(true);
  finishGestures(true);
  finishCc(true);
  send({ t: 'bye' });
  savePairing('');
  forgetProject();
  stopSocket();
  setStatus('pair', 'Disconnected');
});
byId('panic').addEventListener('click', () => {
  clearPresses(true);
  finishCc(false);
  send({ t: 'panic' });
});
function selectTrack(id) {
  if (!live() || id === model.project.you || ccSelection ||
      !model.project.tracks.some(item => item.id === id && playable(item))) return;
  clearPresses(true);
  finishXy(false);
  finishGestures(true);
  finishCc(true);
  if (send({ t: 'track', id })) {
    if (model.screen === 'CC') awaitCcSelection('you', id);
    else awaitXySelection('you', id);
  }
}
tracks.addEventListener('change', () => selectTrack(Number(tracks.value)));
byId('follow').addEventListener('change', event => {
  const on = event.target.checked;
  if (ccSelection) return;
  finishCc(true);
  if (send({ t: 'follow', on })) {
    if (model.screen === 'CC') awaitCcSelection('follow', on);
    else awaitXySelection('follow', on);
  }
});
for (const tab of document.querySelectorAll('#tabs button')) {
  tab.addEventListener('click', () => {
    if (!live()) return;
    model.screenPicked = true;
    selectScreen(tab.dataset.screen);
  });
}
for (const control of document.querySelectorAll('[data-transport]')) {
  const t = control.dataset.transport;
  control.addEventListener('click', () => {
    if (['rec', 'loop', 'met'].includes(t)) edit({ t, on: !model.transport?.[t] });
    else edit({ t: t === 'play' && model.transport?.play ? 'stop' : t });
  });
}
byId('tempo').addEventListener('click', event => {
  const tools = byId('transport-tools');
  tools.hidden = !tools.hidden;
  event.currentTarget.setAttribute('aria-expanded', String(!tools.hidden));
  taps = [];
});
byId('tap-tempo').addEventListener('click', () => {
  if (!canControl()) return;
  const now = performance.now();
  taps = taps.filter(t => now - t < 2500);
  taps.push(now);
  if (taps.length >= 3) {
    const bpm = 60000 * (taps.length - 1) / (now - taps[0]);
    edit({ t: 'bpm', v: Math.round(Math.max(50, Math.min(220, bpm)) * 100) / 100 });
  }
});
for (const type of ['pointerup', 'pointercancel']) {
  window.addEventListener(type, event => {
    noteOff(`p${event.pointerId}`);
    finishGesture(event.pointerId, true);
    if (xyMotion?.pointer === event.pointerId) finishXy(true, true);
    if (ccPointer?.id === event.pointerId) {
      if (type === 'pointercancel') finishCc(true);
      else ccPointer = undefined;
    }
  }, true);
}
const xyLandscape = matchMedia('(orientation: landscape)');
xyLandscape.addEventListener('change', () => {
  finishXy(true);
  finishCc(true);
});
window.addEventListener('keyup', event => noteOff(`k${event.code}`));
window.addEventListener('blur', () => {
  clearPresses(true);
  finishGestures(true);
  finishCc(true);
});
window.addEventListener('pagehide', () => {
  clearPresses(true);
  finishGestures(true);
  finishCc(true);
});
document.addEventListener('visibilitychange', () => {
  if (document.hidden) {
    clearPresses(true);
    finishGestures(true);
    finishCc(true);
  } else if (model.link === 'lost' && model.token) {
    connect();
  } else if (connected()) {
    ping();
  }
});

const fragment = new URLSearchParams(location.hash.slice(1));
const code = fragment.get('p');
if (code !== null) {
  history.replaceState(null, '', location.pathname + location.search);
  if (/^[0-9]{4}$/.test(code)) model.code = code;
} else {
  try {
    model.token = sessionStorage.getItem(pairingKey) ?? '';
  } catch {
    // Continue to manual pairing.
  }
}
connect();
if (navigator.serviceWorker && window.isSecureContext) {
  navigator.serviceWorker.register('/sw.js').catch(() => {});
}
