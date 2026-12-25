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
  token: '',
  code: '',
  project: null,
  transport: null,
  mix: null,
  scene: null,
  macros: null,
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
const presses = new Map();
const gestures = new Map();

const connected = () => model.link === 'ready';
const canControl = () => connected() && model.project?.access === 'control';
const track = () => model.project?.tracks.find(candidate => candidate.id === model.project.you);
const playable = item => ['inst', 'drum', 'audio'].includes(item.kind);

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
  if (!connected()) return false;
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
  byId('workspace').hidden = !connected();
  byId('rejoin').hidden = !model.token || link === 'connecting' || connected();
  refresh();
}

function notice(message) {
  byId('notice').textContent = message;
}

function forgetProject() {
  model.project = null;
  model.transport = null;
  model.mix = null;
  model.scene = null;
  model.macros = null;
  model.lit.clear();
  surfaceKey = undefined;
  trackKey = undefined;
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
  gestures.clear();
  forgetProject();
  stopSocket();
  retry();
}

function connect() {
  clearPresses(true);
  finishGestures(true);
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
    const identity = {
      v: 1, name: 'NDMS Remote', model: 'Browser', track: 0,
      screen: model.screen, follow: true, fc: true, pg: 1,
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
      if (message.why === 'forgotten' || message.why === 'revoked') model.token = '';
      clearPresses(false);
      finishGestures(false);
      forgetProject();
      stopSocket();
      setStatus('blocked', denied[message.why] ?? 'Connection refused. Check the host and pair again.');
      return;
    case 'kicked':
      clearPresses(false);
      finishGestures(false);
      forgetProject();
      stopSocket();
      setStatus('blocked', 'Disconnected by the host');
      return;
  }

  if (!connected()) return;
  if (Number.isSafeInteger(message.g) && Number.isSafeInteger(model.project?.g) &&
      (message.g < model.project.g || (message.g !== model.project.g && message.t !== 'proj'))) return;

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
      if (changed || previous?.you !== message.you) clearPresses(!changed);
      if (changed || previous?.access !== message.access) finishGestures(false);
      if (changed) {
        forgetProject();
        notice('Project changed. Controls now use the new project.');
      } else if (previous?.access === 'control' && message.access === 'play') {
        notice('Host permission changed to note playing only.');
      }
      model.project = message;
      if (!previous && !model.screenPicked && track()?.kind === 'inst') selectScreen('Keys');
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
    case 'mac':
      model.macros = Array.isArray(message.k) ? message : null;
      break;
    case 'theme': {
      const current = message.th?.[message.on];
      if (typeof current?.dark === 'boolean') {
        document.documentElement.dataset.theme = current.dark ? 'dark' : 'light';
      }
      break;
    }
    case 'toast':
      if (typeof message.msg === 'string') notice(message.msg);
      return;
    default:
      return;
  }
  refresh();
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
    finishGestures(true);
    model.screen = screen;
  }
  send({ t: 'sub', s: screen, i: model.macros?.di ?? 0, id: model.macros?.id ?? 0 });
  refresh();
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
  tracks.disabled = !connected() || !items.length;
  byId('follow').checked = project?.follow === true;
  byId('follow').disabled = !project;
  for (const tab of document.querySelectorAll('#tabs button')) {
    tab.setAttribute('aria-pressed', String(tab.dataset.screen === model.screen));
  }
  for (const control of document.querySelectorAll('[data-transport]')) {
    control.disabled = !canControl();
    const active = control.dataset.transport === 'play' ? model.transport?.play :
      control.dataset.transport === 'rec' ? model.transport?.rec : false;
    control.setAttribute('aria-pressed', String(Boolean(active)));
  }
  const tp = model.transport;
  byId('tempo').textContent = tp && Number.isFinite(tp.bpm) ? `${tp.bpm.toFixed(1)} BPM` : '';
  if (!connected()) return;

  const mixShape = model.mix?.ch.map(row => row[0]);
  const sceneShape = model.scene?.tr.map(row => [row.id, row.c?.length, row.k?.length]);
  const macro = model.macros;
  const view = model.screen;
  const shape = view === 'Mixer' ? [mixShape, Boolean(model.mix?.m), items] :
    view === 'Scenes' ? [sceneShape, model.scene?.n, items] :
    view === 'Macros' ? [macro?.id, macro?.di, macro?.pg, macro?.k.map(knob => knob.n), macro?.devs, macro?.pgs] :
    [current?.id, current?.pads, model.octave];
  const nextKey = JSON.stringify([view, shape, canControl()]);
  if (surfaceKey !== nextKey) {
    surfaceKey = nextKey;
    surface.replaceChildren();
    if (view === 'Mixer') buildMixer();
    else if (view === 'Scenes') buildScenes();
    else if (view === 'Macros') buildMacros();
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

function makeRange(label, minimum, maximum, message) {
  const holder = node('label', label);
  const input = document.createElement('input');
  input.type = 'range';
  input.min = minimum;
  input.max = maximum;
  input.step = '.01';
  input.disabled = !canControl();
  const sendPhase = ph => edit({ ...message, v: Number(input.value), ph });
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
  for (const pointer of gestures.keys()) finishGesture(pointer, release);
}

function syncRange(input, value) {
  if (input && Number.isFinite(value) && ![...gestures.values()].some(g => g.input === input)) {
    input.value = value;
  }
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
    group.append(label, undo);
    surface.append(group);
  }
  for (const [id] of model.mix.ch) {
    const row = node('div', undefined, 'mix-row');
    row.dataset.mix = id;
    const name = model.project.tracks.find(item => item.id === id)?.name ?? `Track ${id}`;
    const [volume, fader] = makeRange('Level', 0, 1.5, { t: 'vol', id });
    const [pan, slider] = makeRange('Pan', -1, 1, { t: 'pan', id });
    fader.dataset.kind = 'vol';
    slider.dataset.kind = 'pan';
    const toggles = node('div', undefined, 'mix-actions');
    for (const action of ['mute', 'solo', 'arm']) {
      const toggle = button(action[0].toUpperCase() + action.slice(1), () => {
        edit({ t: action, id, on: toggle.getAttribute('aria-pressed') !== 'true' });
      });
      toggle.dataset.kind = action;
      toggle.disabled = !canControl();
      toggles.append(toggle);
    }
    row.append(node('strong', name), volume, pan, toggles);
    surface.append(row);
  }
}

const slotLabels = ['Empty', 'Ready', 'Queued', 'Playing', 'Recording'];

function launchSlot(id, scene) {
  const entry = model.scene?.tr.find(row => row.id === id);
  const state = entry?.c?.[scene]?.[0];
  if (entry?.w === scene || state === 2) edit({ t: 'cancel', id, i: scene });
  else if (state === 3 || state === 4) edit({ t: 'stopSlot', id, i: scene });
  else if (state === 1) edit({ t: 'launch', id, i: scene });
}

function buildScenes() {
  const bar = node('div', undefined, 'section-bar');
  const stop = button('Stop clips', () => edit({ t: 'stopAll' }));
  stop.disabled = !canControl();
  bar.append(node('h2', 'Scenes'), stop);
  surface.append(bar);
  const session = model.scene;
  if (!session || !session.n) {
    surface.append(node('p', 'No scenes from the host.', 'empty'));
    return;
  }
  for (let i = 0; i < session.n; i++) {
    const row = node('div', undefined, 'scene-row');
    const launch = button(`Scene ${i + 1}`, () => edit({
      t: model.scene.q?.includes(i) ? 'cancelScene' : 'scene', i,
    }));
    launch.dataset.scene = i;
    launch.disabled = !canControl();
    row.append(launch);
    for (const entry of session.tr) {
      if (!entry.c?.[i]) continue;
      const slot = button('', () => launchSlot(entry.id, i));
      slot.dataset.slot = entry.id;
      slot.dataset.row = i;
      row.append(slot);
    }
    surface.append(row);
  }
}

function buildMacros() {
  surface.append(node('h2', 'Macros'));
  const macro = model.macros;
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
  device.addEventListener('change', () => edit({ t: 'nav', s: 'deviceAt', i: Number(device.value) }));
  row.append(device);
  if (macro.pgs?.length) {
    const page = document.createElement('select');
    page.setAttribute('aria-label', 'Macro page');
    page.disabled = !canControl();
    for (const [index, name] of macro.pgs.entries()) page.add(new Option(name, index));
    page.value = macro.pg;
    page.addEventListener('change', () => edit({ t: 'nav', s: 'pageAt', i: Number(page.value) }));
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
    syncRange(byId('master-volume'), model.mix.m?.[0]);
    for (const row of surface.querySelectorAll('[data-mix]')) {
      const found = model.mix.ch.find(record => record[0] === Number(row.dataset.mix));
      if (!found) continue;
      for (const [index, kind] of ['vol', 'pan', 'mute', 'solo', 'arm'].entries()) {
        const control = row.querySelector(`[data-kind="${kind}"]`);
        if (index < 2) syncRange(control, found[index + 1]);
        else control.setAttribute('aria-pressed', String(Boolean(found[index + 1])));
      }
    }
  } else if (model.screen === 'Scenes' && model.scene) {
    for (const launch of surface.querySelectorAll('[data-scene]')) {
      const index = Number(launch.dataset.scene);
      launch.setAttribute('aria-pressed', String(Boolean(model.scene.q?.includes(index))));
    }
    for (const slot of surface.querySelectorAll('[data-slot]')) {
      const id = Number(slot.dataset.slot);
      const index = Number(slot.dataset.row);
      const entry = model.scene.tr.find(row => row.id === id);
      const state = entry?.c?.[index]?.[0] ?? 0;
      const label = entry?.w === index ? 'Queued' : slotLabels[state] ?? 'Empty';
      const name = model.project.tracks.find(item => item.id === id)?.name ?? `Track ${id}`;
      slot.textContent = `${name} · ${label}`;
      slot.disabled = !canControl() || !state;
      slot.setAttribute('aria-pressed', String(state >= 2));
    }
  } else if (model.screen === 'Macros' && model.macros) {
    for (const control of surface.querySelectorAll('[data-macro]')) {
      const knob = model.macros.k[Number(control.dataset.macro)];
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
    model.code = code;
    connect();
  }
});
byId('rejoin').addEventListener('click', connect);
byId('leave').addEventListener('click', () => {
  clearPresses(true);
  finishGestures(true);
  send({ t: 'bye' });
  forgetProject();
  stopSocket();
  setStatus('pair', 'Disconnected');
});
byId('panic').addEventListener('click', () => {
  clearPresses(true);
  send({ t: 'panic' });
});
tracks.addEventListener('change', () => {
  clearPresses(true);
  finishGestures(true);
  send({ t: 'track', id: Number(tracks.value) });
});
byId('follow').addEventListener('change', event => send({ t: 'follow', on: event.target.checked }));
for (const tab of document.querySelectorAll('#tabs button')) {
  tab.addEventListener('click', () => {
    model.screenPicked = true;
    selectScreen(tab.dataset.screen);
  });
}
for (const control of document.querySelectorAll('[data-transport]')) {
  const t = control.dataset.transport;
  control.addEventListener('click', () => edit(t === 'rec' ? { t, on: !model.transport?.rec } : { t }));
}
for (const type of ['pointerup', 'pointercancel']) {
  window.addEventListener(type, event => {
    noteOff(`p${event.pointerId}`);
    finishGesture(event.pointerId, true);
  }, true);
}
window.addEventListener('keyup', event => noteOff(`k${event.code}`));
window.addEventListener('blur', () => {
  clearPresses(true);
  finishGestures(true);
});
window.addEventListener('pagehide', () => {
  clearPresses(true);
  finishGestures(true);
});
document.addEventListener('visibilitychange', () => {
  if (document.hidden) {
    clearPresses(true);
    finishGestures(true);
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
}
connect();
if (navigator.serviceWorker && window.isSecureContext) {
  navigator.serviceWorker.register('/sw.js').catch(() => {});
}
