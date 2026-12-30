// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// WebSocket v1 message shapes follow Nota Remote at ea4778c2.

const byId = id => document.getElementById(id);
const status = byId('status');
const surface = byId('surface');
const macroFullscreen = byId('macro-fullscreen');
const tracks = byId('tracks');
const noteNames = ['C', 'C♯', 'D', 'D♯', 'E', 'F', 'F♯', 'G', 'G♯', 'A', 'A♯', 'B'];
const title = pitch => noteNames[pitch % 12] + (Math.floor(pitch / 12) - 1);
const isPitch = pitch => Number.isInteger(pitch) && pitch >= 0 && pitch <= 127;
const keysModes = ['Keyboard', 'Scale', 'Chords'];
const keysVelocity = 0.85;
const padRates = [['1/4', 1], ['1/4T', 1.5], ['1/8', 2], ['1/8T', 3],
  ['1/16', 4], ['1/16T', 6], ['1/32', 8], ['1/32T', 12]];
const major = [0, 2, 4, 5, 7, 9, 11];
const minor = [0, 2, 3, 5, 7, 8, 10];
const flatNames = ['C', 'D♭', 'D', 'E♭', 'E', 'F', 'F♯', 'G', 'A♭', 'A', 'B♭', 'B'];
const pairingKey = 'ndms-remote-pairing';
const keysPrefsStorage = 'ndms-remote-keys';
const padPrefsStorage = 'ndms-remote-pads';
const macroFollowStorage = 'ndms-remote-macro-follow';
const padBanks = [36, 48, 60, 72];
const sessionGridStorage = 'ndms-remote-session-grid';
const openGroupsStorage = 'ndms-remote-open-groups';

const phoneStorage = 'ndms-remote-phone';
const screens = ['Pads', 'Keys', 'XY', 'CC', 'Mixer', 'Macros', 'Scenes'];
// What this phone chose. The song's own choices stay with the host.
const phone = restorePhone();

const model = {
  socket: null,
  connection: 0,
  token: '',
  kept: false,
  code: '',
  project: null,
  fresh: false,
  transport: null,
  mix: null,
  scene: null,
  sessionGrid: restoreSessionGrid(),
  openGroups: restoreOpenGroups(),
  clips: new Map(),
  macros: null,
  mappedPositions: [],
  learn: null,
  learning: false,
  learned: null,
  players: {},
  macroFollow: restoreMacroFollow(),
  macroFrame: null,
  xy: null,
  art: null,
  lit: new Set(),
  screen: phone.screen ?? 'Pads',
  screenPicked: phone.screen !== null,
  keys: restoreKeysPrefs(),
  pads: restorePadPrefs(),
  link: 'pair',
  host: '',
  via: '',
  rtt: -1,
  retries: 0,
};

let retryTimer;
let unreachableTimer;
let everConnected = false;
let roundTrips = [];
let toastTimer;
let learnedTimer;
let countTimer;
let positionAt = 0;
let positionFrame;
let pingTimer;
let handshakeTimer;
let lastPong;
let awake;
let surfaceKey;
let macroPageWaits = false;
let trackKey;
let sectionKey;
let xyPoint = [.5, .5];
let xyMotion;
let xySelection;
let xyRevision;
let taps = [];
const presses = new Map();
const padRolls = new Map();
const padSlides = new Map();
let padRepeat = false;
let padRate = 4;
const keyPointers = new Map();
const noteExpression = new Map();
let noteExpressionFrame;
const gestures = new Map();
const faderValues = new WeakMap();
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

function guessName() {
  const agent = navigator.userAgent ?? '';
  if (/iPad/.test(agent) || (/Macintosh/.test(agent) && navigator.maxTouchPoints > 1)) return 'iPad';
  if (/iPhone/.test(agent)) return 'iPhone';
  if (/Android/.test(agent)) return /Mobile/.test(agent) ? 'Android phone' : 'Android tablet';
  return 'Phone';
}

function restorePhone() {
  let saved;
  try { saved = JSON.parse(localStorage.getItem(phoneStorage)); } catch { /* Defaults suffice. */ }
  return {
    name: typeof saved?.name === 'string' && saved.name ? saved.name : guessName(),
    screen: screens.includes(saved?.screen) ? saved.screen : null,
    track: Number.isSafeInteger(saved?.track) && saved.track > 0 ? saved.track : 0,
    follow: saved?.follow === true,
    haptics: saved?.haptics !== false,
    countIn: saved?.countIn !== false,
    xyHold: saved?.xyHold !== false,
  };
}

function keepPhone(change) {
  if (Object.entries(change).every(([key, value]) => phone[key] === value)) return;
  Object.assign(phone, change);
  try { localStorage.setItem(phoneStorage, JSON.stringify(phone)); } catch { /* Keep in memory. */ }
}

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
  return [...new Set([...presses.values()].flatMap(press => press.pitches))];
}

function noteOn(key, pitches, velocity, target) {
  if (!live() || !midiTrack() || presses.has(key)) return;
  if (model.screen === 'Pads' && model.pads.fullVel) velocity = 1;
  const held = heldPitches();
  const sounding = pitches.filter(pitch => {
    if (!isPitch(pitch)) return false;
    if (!held.includes(pitch)) return send({ t: 'on', p: pitch, v: velocity });
    return model.screen !== 'Pads' || retriggerPad(pitch, velocity);
  });
  if (sounding.length) {
    buzz();
    presses.set(key, { pitches: sounding, target });
    if (model.screen === 'Pads' && padRepeat && key !== 'activation') {
      const [pitch] = sounding;
      if (!padRolls.has(pitch)) {
        const roll = { target, velocity, rate: padRate, bend: 0, last: performance.now() };
        padRolls.set(pitch, roll);
        armPadRoll(pitch, roll);
        showPadRoll(roll);
      }
    }
    updateLights();
  }
}

function buzz() {
  if (phone.haptics) navigator.vibrate?.(8);
}

function noteOff(key) {
  const press = presses.get(key);
  if (!press) return;
  presses.delete(key);
  padSlides.delete(key);
  const held = heldPitches();
  for (const pitch of press.pitches) {
    if (held.includes(pitch)) continue;
    stopPadRoll(pitch);
    for (let d = 0; d < 3; d++) noteExpression.delete(pitch * 4 + d);
    send({ t: 'off', p: pitch });
  }
  updateLights();
}

function clearPresses(release) {
  const pitches = heldPitches();
  presses.clear();
  clearPadRolls();
  keyPointers.clear();
  noteExpression.clear();
  if (noteExpressionFrame !== undefined) cancelAnimationFrame(noteExpressionFrame);
  noteExpressionFrame = undefined;
  if (release) {
    for (const pitch of pitches) send({ t: 'off', p: pitch });
  }
  updateLights();
}

function setStatus(link, detail) {
  model.link = link;
  status.textContent = detail;
  status.dataset.state = link;
  byId('about-link').hidden = !connected();
  byId('host').textContent = model.host;
  byId('pair-form').hidden = connected();
  byId('pair-form').querySelector('button[type="submit"]').disabled = link === 'connecting';
  byId('rejoin').hidden = !model.token || link === 'connecting' || connected();
  refresh();
}

function notice(message) {
  byId('notice').textContent = message;
}

function toast(message) {
  const line = byId('toast');
  line.textContent = message;
  line.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { line.hidden = true; }, 2600);
}

// The average delay and its limit follow Nota app.svelte.ts.
const weak = () => model.rtt > 50;

function showDelay(milliseconds) {
  roundTrips = [...roundTrips, milliseconds].slice(-5);
  model.rtt = Math.round(roundTrips.reduce((sum, value) => sum + value, 0) / roundTrips.length);
  status.dataset.state = weak() ? 'weak' : 'ready';
  status.textContent = weak() ? `Weak · ${model.rtt} ms` : `Connected · ${model.via} · ${model.rtt} ms`;
}

// A lost link gets ten seconds before the checklist, and a first connection gets four.
function awaitHost() {
  unreachableTimer ??= setTimeout(() => { byId('unreachable').hidden = false; }, everConnected ? 10000 : 4000);
}

function stopAwaitingHost() {
  clearTimeout(unreachableTimer);
  unreachableTimer = undefined;
  byId('unreachable').hidden = true;
}

function clearSnapshots() {
  showControllerFocus(null);
  model.transport = null;
  model.mix = null;
  model.scene = null;
  model.clips.clear();
  model.macros = null;
  model.mappedPositions = [];
  model.players = {};
  model.learn = null;
  model.learning = false;
  model.learned = null;
  model.macroFrame = null;
  model.art = null;
  ccSelection = undefined;
  xySelection = undefined;
  clearXy();
  model.lit.clear();
  surfaceKey = undefined;
}

// A host that remembers this phone lets it return in a new tab. Otherwise the token stays in this one.
function savePairing(value) {
  for (const [store, used] of [[() => localStorage, model.kept], [() => sessionStorage, !model.kept]]) {
    try {
      if (value && used) store().setItem(pairingKey, value);
      else store().removeItem(pairingKey);
    } catch {
      // Browsers that disallow storage can still reconnect within this page.
    }
  }
}

function loadPairing() {
  for (const [store, kept] of [[() => sessionStorage, false], [() => localStorage, true]]) {
    try {
      model.token = store().getItem(pairingKey) ?? '';
    } catch {
      // Continue to manual pairing.
    }
    if (model.token) {
      model.kept = kept;
      return;
    }
  }
}

function forgetPairing({ keepTheme = false } = {}) {
  model.token = '';
  savePairing('');
  model.kept = false;
  if (!keepTheme) remoteTheme.forget();
}

function pairWith(code) {
  // A remembered phone shows its earlier token with the code, and keeps it if the code fails.
  if (!model.kept) forgetPairing({ keepTheme: true });
  model.code = code;
}

function forgetProject() {
  model.project = null;
  model.fresh = false;
  clearSnapshots();
  trackKey = undefined;
}

function stopSocket() {
  releaseScreen();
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
    stopAwaitingHost();
    setStatus('pair', 'Host unavailable');
    return;
  }
  awaitHost();
  setStatus('lost', 'Connection lost. Reconnecting…');
  const delay = Math.min(3000, 400 * 2 ** model.retries++);
  retryTimer = setTimeout(connect, delay);
}

function sessionLost() {
  showControllerFocus(null);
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
      v: 1, name: phone.name, model: guessName(),
      track: previous ? (previous.you > 0 ? previous.you : 0) : phone.track,
      screen: model.screen, follow: previous ? previous.follow !== false : phone.follow,
      fc: model.macroFollow, pg: 1,
    };
    raw(model.code ? { t: 'pair', code: model.code, token: model.token || undefined, ...identity } : {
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
  replaced: 'Opened in another tab. Reconnect to use this one.',
  rate: 'Too many attempts. Wait and try a new code from NDMS.',
  version: 'This version cannot connect to the host.',
};

function receive(message) {
  switch (message.t) {
    case 'welcome':
      clearTimeout(handshakeTimer);
      model.code = '';
      if (typeof message.token === 'string') model.token = message.token;
      model.kept = message.keep === true;
      savePairing(model.token);
      model.connection = message.conn;
      everConnected = true;
      stopAwaitingHost();
      if (typeof message.name === 'string' && message.name) keepPhone({ name: message.name });
      byId('player-name').value = phone.name;
      model.host = typeof message.host === 'string' ? message.host : '';
      model.via = message.via === 'usb' ? 'USB' : 'Wi-Fi';
      model.retries = 0;
      model.rtt = -1;
      roundTrips = [];
      lastPong = performance.now();
      setStatus('ready', `Connected · ${model.via}`);
      clearInterval(pingTimer);
      pingTimer = setInterval(ping, 1000);
      ping();
      return;
    case 'denied':
      model.code = '';
      stopAwaitingHost();
      if (message.why === 'forgotten' || message.why === 'revoked') {
        forgetPairing();
      }
      clearPresses(false);
      finishGestures(false);
      finishCc(false);
      forgetProject();
      stopSocket();
      setStatus('blocked', denied[message.why] ?? 'Connection refused. Check the host and pair again.');
      return;
    case 'kicked':
      if (!model.kept) forgetPairing();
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
        showDelay(Math.max(0, Math.round(lastPong - message.c)));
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
        if (accessChanged) {
          ccEditing = -1;
          model.learn = null;
        }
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
        model.macroFrame = null;
        model.lit.clear();
      }
      if (changed) {
        notice('Project changed. Controls now use the new project.');
      } else if (previous?.access === 'control' && message.access === 'play') {
        notice('Host permission changed to note playing only.');
      }
      if (previous?.access !== message.access) finishXy(false);
      model.project = message;
      keepPhone({ track: message.you ?? 0, follow: message.follow === true });
      if (previous?.rev !== message.rev || previous?.scenes !== message.scenes) pruneClips();
      model.fresh = true;
      if (previous ? trackChanged : !model.screenPicked) {
        const kind = track()?.kind;
        // An audio track has no notes to play. Its transport is what a phone can use.
        if (kind === 'audio' && model.screen !== 'Macros') openTransport(true);
        if (['Keys', 'Pads'].includes(model.screen) && (kind === 'inst' || kind === 'drum')) {
          selectScreen(kind === 'inst' ? 'Keys' : 'Pads');
        }
      }
      break;
    }
    case 'tp':
      model.transport = message;
      positionAt = performance.now();
      break;
    case 'foc':
      showControllerFocus(message);
      return;
    case 'lit':
      model.lit = new Set(Array.isArray(message.n) ? message.n : []);
      break;
    case 'mix':
      model.mix = Array.isArray(message.ch) ? message : null;
      break;
    case 'ses':
      model.scene = Array.isArray(message.tr) ? message : null;
      break;
    case 'clips': {
      const changed = readClips(message);
      if (model.screen === 'Scenes' && changed.size) {
        const rows = sceneRows(), tracks = sceneTracks();
        for (const key of changed) {
          const slot = sceneSlots.get(key);
          if (slot && rows.has(Number(slot.dataset.slot))) updateSceneSlot(slot, rows, tracks);
        }
      }
      return;
    }
    case 'who':
      model.players = message.p ?? {};
      break;
    case 'learn': {
      const pending = canControl() && message.on && typeof message.pend === 'string' ? message.pend : null;
      if (pending !== model.learn && ['XY', 'Macros'].includes(model.screen)) finishGestures(false);
      model.learn = pending;
      model.learning = canControl() && message.on === true;
      if (!model.learning) model.learned = null;
      break;
    }
    case 'learned':
      model.learned = `${message.src} → ${message.dst}`;
      clearTimeout(learnedTimer);
      learnedTimer = setTimeout(() => {
        model.learned = null;
        showLearn();
      }, 6000);
      break;
    case 'mac': {
      if (message.id !== model.project.you) return;
      const previous = macros();
      if (model.screen === 'Macros' && previous && (previous.di !== message.di || previous.pg !== message.pg || previous.auto !== message.auto)) {
        model.macroFrame = null;
      }
      model.macros = Array.isArray(message.k) ? message : null;
      break;
    }
    case 'led':
      if (model.screen !== 'Macros' || !matchesMacroPage(message)) return;
      model.macroFrame = readMacroFrame(message);
      updateMacroDisplay();
      return;
    case 'art':
      if (model.screen !== 'CC' || !canControl() || ccSelection || message.id !== model.project.you) return;
      model.art = readArt(message);
      break;
    case 'xy': {
      if (model.screen !== 'XY' || !track() || message.id !== model.project.you || xySelection) return;
      const previous = model.xy;
      model.xy = message.x && message.y ? message : null;
      // The host ends a touch whose parameter went. It still holds one that was only renamed.
      if (xyShape(previous) !== xyShape(model.xy)) finishXy(true);
      const point = [message.x, message.y].map((axis, i) =>
        axis?.map ? xyPoint[i] : Number.isFinite(axis?.v) ? clampXy(axis.v) : .5);
      if (!xyMotion) xyPoint = point;
      xyRevision = model.project.rev;
      break;
    }
    case 'theme':
      remoteTheme.receive(message);
      return;
    case 'toast':
      if (typeof message.msg === 'string') toast(message.msg);
      return;
    default:
      return;
  }
  refresh();
}

function showControllerFocus(focus) {
  const line = byId('controller-focus');
  let text = '';
  if (focus?.on && focus.mode === 'device') {
    text = focus.id > 0 ? `${focus.tn} · ${focus.dev || 'no device'}` : 'No track';
    if (focus.dev && focus.pn > 1) text += ` · ${focus.pg + 1} / ${focus.pn}`;
  } else if (focus?.on && Array.isArray(focus.bank)) {
    const mode = focus.mode === 'send' ? `Send ${String.fromCharCode(65 + (focus.send ?? 0))}` :
      focus.mode === 'pan' ? 'Pan' : 'Volume';
    text = `${mode} · tracks ${focus.bank[0]}–${focus.bank[1]}`;
  }
  line.hidden = !text;
  line.textContent = text ? `Knobs: ${text}` : '';
  line.title = text ? `${focus.ctl}: ${text}` : '';
}

// The strip that every screen shows while MIDI Learn is on, as Nota's Banner.svelte.
function showLearn() {
  const strip = byId('learn');
  const on = live() && model.learning;
  strip.hidden = !on;
  const [title, hint] = !on ? ['', '']
    : model.learned ? [`Mapped ${model.learned}`, 'Choose another control in NDMS to keep mapping.']
    : model.learn ? [`NDMS is listening: ${model.learn}`,
      'Move a macro, an XY axis or tilt the phone. Pads, keys and the mixer can’t be mapped.']
    : ['MIDI Learn is on in NDMS', 'Choose a control in NDMS, then move a macro, an XY axis or tilt the phone.'];
  for (const [selector, text] of [['strong', title], ['p', hint]]) {
    const line = strip.querySelector(selector);
    if (line && line.textContent !== text) line.textContent = text;
  }
}

function showTrackInfo(current) {
  const others = model.players[current?.id];
  const parts = current ? [
    current.dev,
    model.project.follow && 'following NDMS',
    Array.isArray(others) && others.length && `with ${others.join(', ')}`,
  ] : [model.project && 'No track to play'];
  const text = parts.filter(Boolean).join(' · ');
  const line = byId('track-info');
  if (line.textContent !== text) line.textContent = text;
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

function openTransport(open) {
  byId('transport-tools').hidden = !open;
  byId('tempo').setAttribute('aria-expanded', String(open));
  taps = [];
}

// The host sends the position in steps. In between it runs on at the tempo while the song plays.
function songBeat() {
  const tp = model.transport;
  const since = tp?.play && live() ? (performance.now() - positionAt) / 60000 * tp.bpm : 0;
  return Math.max(0, (tp?.pos ?? 0) + (Number.isFinite(since) ? since : 0));
}

function showPosition() {
  const beat = songBeat();
  const bar = `${Math.floor(beat / 4) + 1}.${Math.floor(beat % 4) + 1}`;
  const show = (line, text) => { if (line && line.textContent !== text) line.textContent = text; };
  if (model.transport) show(byId('tempo').querySelector('.bar'), bar);
  show(byId('position'), `${bar}.${Math.floor(beat * 4 % 4) + 1}`);
  const list = byId('sections');
  const sections = Array.isArray(model.project?.sections) ? model.project.sections : [];
  sections.forEach(([, start], i) => {
    const next = sections[i + 1]?.[1];
    const current = String(beat >= start && (next === undefined || beat < next));
    const section = list.children[i];
    if (section && section.getAttribute('aria-current') !== current) section.setAttribute('aria-current', current);
  });
}

function runPosition() {
  positionFrame = undefined;
  showPosition();
  if (model.transport?.play && live()) positionFrame = requestAnimationFrame(runPosition);
}

function record() {
  if (model.transport?.rec) return edit({ t: 'rec', on: false });
  // A host that takes no recordings from phones says so at once instead of after a count-in.
  if (model.transport?.play || model.transport?.arm === false || !phone.countIn) return edit({ t: 'rec', on: true });
  if (canControl() && countTimer === undefined) countIn();
}

// Four beats at the song's tempo, then the take. A tap anywhere stops it.
function countIn() {
  const cover = byId('count-in');
  const number = cover.querySelector('strong');
  const bpm = model.transport?.bpm;
  let beats = 4;
  number.textContent = beats;
  cover.hidden = false;
  cover.focus({ preventScroll: true });
  countTimer = setInterval(() => {
    beats--;
    number.textContent = beats;
    if (beats > 0) return;
    stopCountIn();
    edit({ t: 'rec', on: true });
  }, 60000 / (Number.isFinite(bpm) ? Math.max(20, bpm) : 120));
}

function stopCountIn() {
  if (countTimer === undefined) return;
  clearInterval(countTimer);
  countTimer = undefined;
  byId('count-in').hidden = true;
  document.querySelector('[data-transport="rec"]').focus({ preventScroll: true });
}

// Tap window and section endpoints follow BigTransport.svelte.
function updateTransport(project) {
  const tp = model.transport;
  const enabled = canControl();
  if (!enabled) {
    taps = [];
    stopCountIn();
  }
  for (const control of document.querySelectorAll('[data-transport]')) {
    const t = control.dataset.transport;
    control.disabled = !enabled || (t === 'undo' && !tp?.can);
    if (t !== 'stop' && t !== 'undo') control.setAttribute('aria-pressed', String(Boolean(tp?.[t])));
  }
  byId('tap-tempo').disabled = !enabled;
  const tempo = byId('tempo');
  if (!Number.isFinite(tp?.bpm)) {
    tempo.textContent = 'Transport';
  } else if (tempo.dataset.bpm !== String(tp.bpm) || !tempo.querySelector('.bar')) {
    tempo.dataset.bpm = tp.bpm;
    tempo.replaceChildren(node('span', '', 'bar'), node('span', `${tp.bpm.toFixed(2)} BPM`));
  }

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
      section.append(node('small'));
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
    const pressed = String(Boolean(looping));
    if (element.getAttribute('aria-pressed') !== pressed) {
      element.setAttribute('aria-pressed', pressed);
      element.querySelector('small').textContent = looping ? 'Looping' : `Bar ${Math.floor(start / 4) + 1}`;
    }
  });
  if (positionFrame === undefined) runPosition();
  else showPosition();
}

function stepTrack(step) {
  const list = (model.project?.tracks ?? []).filter(playable);
  const at = list.findIndex(item => item.id === model.project.you);
  const next = list[(Math.max(at, step < 0 ? 0 : -1) + step + list.length) % list.length];
  if (next) selectTrack(next.id);
}

function refresh() {
  const project = model.project;
  const current = track();
  const items = (project?.tracks ?? []).filter(item => playable(item) ||
    (model.screen === 'Macros' && item.id === current?.id));
  const labels = items.map(({ id, name }) => {
    const players = model.players[id];
    return [id, Array.isArray(players) && players.length ? name + ' · ' + players.join(', ') : name];
  });
  const key = JSON.stringify(labels);
  if (trackKey !== key) {
    trackKey = key;
    tracks.replaceChildren(...labels.map(([id, name]) => new Option(name, id)));
  }
  byId('player-name').disabled = !live();
  showTrackInfo(current);
  showLearn();
  // Macros has its own arrows, which also reach groups.
  const elsewhere = model.screen === 'Macros';
  for (const step of [byId('previous-track'), byId('next-track')]) {
    step.hidden = elsewhere;
    step.disabled = elsewhere || !live() || !items.some(item => item.id !== current?.id) ||
      Boolean(xySelection || ccSelection);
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
  showSessionGrid();
  if (macroFullscreen.open && (!live() || model.screen !== 'Macros')) macroFullscreen.close();
  if (!live()) return;

  const mixShape = model.mix?.ch.map(row => row[0]);
  const sceneShape = model.scene?.tr.map(row => [row.id, row.k, row.partial]);
  const macro = macros();
  const view = model.screen;
  const shape = view === 'Mixer' ? [mixShape, Boolean(model.mix?.m), project.tracks, [...model.openGroups]] :
    view === 'Scenes' ? [sceneShape, model.scene?.n, scenesAcross(), [...model.openGroups],
      project.tracks.map(({ id, kind, grp, name, color }) => [id, kind, grp, name, color])] :
    view === 'Macros' ? [current?.id, current?.name, project.tracks.map(({ id, kind }) => [id, kind]),
      macro?.id, macro?.di, macro?.pg, macro?.k.map(knob => [knob.n, knob.map]), macro?.devs, macro?.pgs, model.learn, macro?.auto] :
    view === 'XY' ? [current?.id, xyShape(model.xy), model.learn] :
    view === 'CC' ? [current?.id, current?.kind, ccSelection, ccEditing, showArt, showArt && model.art] :
    view === 'Keys' ? [current?.id, current?.kind, current?.mpe, model.keys, effectiveKey(), deviceForm()] :
    [current?.id, current?.kind, current?.pads, model.pads.bank, deviceForm()];
  // Keys remains playable at either access level. Preserve held pointers across host updates.
  const nextKey = JSON.stringify([view, shape, view !== 'Keys' && canControl()]);
  // A finger keeps its knob while the controller turns the page (Macros.svelte 131). The new page
  // comes up when the finger lifts.
  macroPageWaits = surfaceKey !== nextKey && view === 'Macros' && Boolean(macro) && canControl() &&
    [...gestures.values()].some(({ input }) => input.isConnected && input.dataset.macro !== undefined);
  if (macroPageWaits) return;
  if (surfaceKey !== nextKey) {
    surfaceKey = nextKey;
    if (view === 'Keys' || view === 'Pads') clearPresses(true);
    // The control under the finger goes, so the host has to hear the end of its touch.
    for (const pointer of gestures.keys()) finishGesture(pointer, true);
    clearTapPresses();
    const focus = surface.contains(document.activeElement) ? document.activeElement.dataset : {};
    if (clipResize) {
      for (const canvas of surface.querySelectorAll('.clip-preview')) clipResize.unobserve(canvas);
    }
    surface.replaceChildren();
    sceneSlots.clear();
    if (!canControl() && ['Mixer', 'Macros', 'Scenes'].includes(view)) {
      surface.append(node('p', 'NDMS lets this phone play notes only.', 'empty'));
    }
    if (view === 'Mixer') buildMixer();
    else if (view === 'Scenes') buildScenes();
    else if (view === 'Macros') buildMacros();
    else if (view === 'XY') buildXy();
    else if (view === 'CC') {
      buildCc();
      if (focus.ccFocus) {
        [...surface.querySelectorAll('[data-cc-focus]')]
          .find(control => control.dataset.ccFocus === focus.ccFocus)?.focus({ preventScroll: true });
      }
    }
    else if (view === 'Keys' && midiTrack()) buildKeys();
    else buildNotes(view, current);
    if (focus.trackGroup) {
      [...surface.querySelectorAll('[data-track-group]')]
        .find(control => control.dataset.trackGroup === focus.trackGroup)?.focus({ preventScroll: true });
    }
  }
  updateSurface();
  updateLights();
}

function restorePadPrefs() {
  let saved;
  try { saved = JSON.parse(localStorage.getItem(padPrefsStorage)); } catch { /* Use defaults. */ }
  return {
    bank: Number.isInteger(saved?.bank) && padBanks[saved.bank] !== undefined ? saved.bank : 0,
    fullVel: saved?.fullVel === true,
  };
}

function changePadPrefs(change) {
  Object.assign(model.pads, change);
  try { localStorage.setItem(padPrefsStorage, JSON.stringify(model.pads)); } catch { /* Keep in memory. */ }
  refresh();
}

function retriggerPad(pitch, velocity) {
  if (!send({ t: 'off', p: pitch }) || !send({ t: 'on', p: pitch, v: velocity })) return false;
  noteExpression.delete(pitch * 4);
  const bend = padRolls.get(pitch)?.bend;
  if (bend) send({ t: 'x', p: pitch, d: 0, v: Math.round(bend * 1000) / 1000 });
  return true;
}

// Schedule from the last due hit. A throttled timer starts a new grid without catch-up.
function armPadRoll(pitch, roll) {
  const bpm = model.transport?.bpm;
  const step = 60000 / (Number.isFinite(bpm) ? Math.max(20, bpm) : 120) / padRates[roll.rate][1];
  const due = roll.last + step;
  clearTimeout(roll.timer);
  roll.timer = setTimeout(() => {
    if (!retriggerPad(pitch, roll.velocity)) {
      stopPadRoll(pitch);
      return;
    }
    buzz();
    const now = performance.now();
    roll.last = now - due < step / 2 ? due : now;
    armPadRoll(pitch, roll);
  }, Math.max(0, due - performance.now()));
}

function showPadRoll({ target, rate, bend }) {
  target.querySelector('.pad-roll').textContent =
    padRates[rate][0] + (bend ? ` · ${bend > 0 ? '+' : ''}${bend.toFixed(1)} st` : '');
}

function stopPadRoll(pitch) {
  const roll = padRolls.get(pitch);
  if (!roll) return;
  clearTimeout(roll.timer);
  padRolls.delete(pitch);
  noteExpression.delete(pitch * 4);
  roll.target.querySelector('.pad-roll').textContent = '';
}

function clearPadRolls() {
  for (const pitch of padRolls.keys()) stopPadRoll(pitch);
  padSlides.clear();
}

function slidePad(event, pitch) {
  const slide = padSlides.get(`p${event.pointerId}`);
  const roll = padRolls.get(pitch);
  if (slide?.pitch !== pitch || !roll) return;
  const rate = Math.min(padRates.length - 1, Math.max(0, slide.rate + Math.trunc((slide.y - event.clientY) / slide.h)));
  const bend = track()?.mpe ? slideBend((event.clientX - slide.x) / slide.w, 1) : 0;
  if (!Number.isFinite(rate) || !Number.isFinite(bend)) return;
  if (rate === roll.rate && bend === roll.bend) return;
  if (bend !== roll.bend) {
    roll.bend = bend;
    queueNoteExpression(pitch, 0, bend);
  }
  if (rate !== roll.rate) {
    roll.rate = rate;
    armPadRoll(pitch, roll);
  }
  showPadRoll(roll);
}

function buildNotes(view, current) {
  const heading = node('div', undefined, 'section-bar');
  heading.append(node('h2', view));
  surface.append(heading);
  if (current?.kind === 'audio') {
    const empty = node('div', undefined, 'no-notes');
    empty.append(node('strong', `${current.name} is an audio track`),
      node('p', 'There is no instrument to play. Pick an instrument track, or use the transport to record.', 'empty'),
      button('Choose another track', () => {
        tracks.focus();
        try { tracks.showPicker?.(); } catch { /* The focused list still opens with a tap. */ }
      }));
    surface.append(empty);
    return;
  }
  if (!midiTrack()) {
    surface.append(node('p', 'Select an instrument or drum track to play notes.', 'empty'));
    return;
  }
  const hint = node('p', undefined, 'pads-hint');
  if (view === 'Pads') {
    heading.classList.add('pads-bar');
    const banks = node('div', undefined, 'pad-banks');
    banks.setAttribute('role', 'group');
    banks.setAttribute('aria-label', 'Bank');
    padBanks.forEach((base, bank) => {
      const pick = button(title(base), () => changePadPrefs({ bank }));
      pick.setAttribute('aria-pressed', String(bank === model.pads.bank));
      banks.append(pick);
    });
    const full = button('Full velocity', () => {
      changePadPrefs({ fullVel: !model.pads.fullVel });
      full.setAttribute('aria-pressed', String(model.pads.fullVel));
    });
    full.setAttribute('aria-pressed', String(model.pads.fullVel));
    const rate = button(padRates[padRate][0], () => {
      padRate = (padRate + 1) % padRates.length;
      rate.textContent = padRates[padRate][0];
      rate.setAttribute('aria-label', `Repeat rate, ${rate.textContent}`);
    });
    rate.setAttribute('aria-label', `Repeat rate, ${rate.textContent}`);
    const repeat = button('Repeat', () => {
      padRepeat = !padRepeat;
      repeat.setAttribute('aria-pressed', String(padRepeat));
      hint.hidden = !padRepeat;
      if (!padRepeat) {
        for (const [pitch, roll] of padRolls) {
          if (roll.bend) send({ t: 'x', p: pitch, d: 0, v: 0 });
        }
        clearPadRolls();
      }
    });
    repeat.setAttribute('aria-pressed', String(padRepeat));
    heading.append(banks, full, repeat, rate);
    hint.textContent = `Hold a pad and slide up or down for the rate${current.mpe ? ', sideways to bend' : ''}.`;
    hint.hidden = !padRepeat;
  }
  const noteGrid = node('div', undefined, 'grid');
  const form = deviceForm();
  const cols = form === 'portrait' ? 4 : 8;
  const count = form === 'tablet' ? 32 : 16;
  noteGrid.style.gridTemplateColumns = `repeat(${cols}, minmax(0, 1fr))`;
  const names = new Map(current.pads ?? []);
  for (let i = 0; i < count; i++) {
    const row = Math.floor(i / cols);
    const pitch = padBanks[model.pads.bank] + count - (row + 1) * cols + i % cols;
    const label = names.get(pitch) || title(pitch);
    const pad = noteButton('', 'note', [pitch], .8);
    pad.setAttribute('aria-label', label);
    const rollReadout = node('span', undefined, 'pad-roll');
    rollReadout.setAttribute('aria-hidden', 'true');
    pad.append(node('small', String(pitch - 35)), rollReadout, node('span', label, 'pad-name'));
    if (label !== title(pitch)) pad.append(node('small', title(pitch)));
    pad.addEventListener('pointerdown', event => {
      if (event.button !== 0 || !pad.isConnected) return;
      event.preventDefault();
      try { pad.setPointerCapture(event.pointerId); } catch { /* Pointer may already be released. */ }
      const key = `p${event.pointerId}`;
      const box = pad.getBoundingClientRect();
      const velocity = Math.max(.2, Math.min(1, 1 - (event.clientY - box.top) / box.height + .15));
      noteOn(key, [pitch], Number.isFinite(velocity) ? velocity : .8, pad);
      const roll = padRolls.get(pitch);
      if (presses.has(key) && roll) {
        padSlides.set(key, {
          pitch, rate: roll.rate, x: event.clientX, y: event.clientY,
          w: Math.max(8, box.width), h: Math.max(12, box.height / 2),
        });
      }
    });
    pad.addEventListener('pointermove', event => slidePad(event, pitch));
    pad.addEventListener('lostpointercapture', event => noteOff(`p${event.pointerId}`));
    noteGrid.append(pad);
  }
  surface.append(noteGrid);
  if (view === 'Pads') surface.append(hint);
}

function noteButton(label, className, pitches, velocity) {
  const target = button(label);
  target.className = className;
  if (pitches.length === 1) target.dataset.pitch = pitches[0];
  else target.dataset.chord = pitches.join(',');
  target.disabled = !pitches.some(isPitch);
  target.addEventListener('keydown', event => {
    if (event.code !== 'Space' && event.code !== 'Enter') return;
    event.preventDefault();
    if (!event.repeat) noteOn(`k${event.code}`, pitches, velocity, target);
  });
  target.addEventListener('click', event => {
    if (event.detail !== 0) return;
    noteOn('activation', pitches, velocity, target);
    noteOff('activation');
  });
  return target;
}

function targetPitches(target) {
  return target.dataset.chord === undefined ? [Number(target.dataset.pitch)] :
    target.dataset.chord.split(',').map(Number);
}

function updateLights() {
  const held = new Set(heldPitches());
  const activeTargets = new Set([...presses.values()].map(press => press.target));
  const keybed = surface.querySelector('.keys-play');
  if (keybed) {
    const color = track()?.color;
    keybed.style.setProperty('--keys-track-color', validColor(color) ? color : 'var(--accent)');
  }
  for (const pad of surface.querySelectorAll('[data-pitch], [data-chord]')) {
    const notes = targetPitches(pad);
    pad.classList.toggle('held', notes.length === 1 ? held.has(notes[0]) : activeTargets.has(pad));
    pad.classList.toggle('lit', notes.every(note => model.lit.has(note)));
  }
}

// Keys modes and gestures follow Nota ea4778c2, src/web/remote/src/screens/Keys.svelte.
function validKey(key) {
  return key && Number.isInteger(key.root) && key.root >= 0 && key.root < 12 &&
    typeof key.minor === 'boolean';
}

function projectKey() {
  const key = model.project?.key;
  return validKey(key) ? { root: key.root, minor: key.minor } : null;
}

function effectiveKey() {
  return model.keys.key ?? projectKey() ?? { root: 0, minor: false };
}

function restoreKeysPrefs() {
  let saved;
  try { saved = JSON.parse(localStorage.getItem(keysPrefsStorage)); } catch { /* Defaults suffice. */ }
  return {
    mode: keysModes.includes(saved?.mode) ? saved.mode : 'Scale',
    octave: Number.isInteger(saved?.octave) && saved.octave >= 0 && saved.octave <= 7 ? saved.octave : 3,
    expressive: saved?.expressive === true,
    key: validKey(saved?.key) ? { root: saved.key.root, minor: saved.key.minor } : null,
  };
}

function changeKeysPrefs(change) {
  Object.assign(model.keys, change);
  try { localStorage.setItem(keysPrefsStorage, JSON.stringify(model.keys)); } catch { /* Keep in memory. */ }
  refresh();
}

function deviceForm() {
  if (Math.min(window.innerWidth, window.innerHeight) >= 600) return 'tablet';
  return window.innerWidth > window.innerHeight ? 'landscape' : 'portrait';
}

function keyName(key) {
  return (key.minor ? noteNames : flatNames)[key.root] + (key.minor ? ' minor' : ' major');
}

function buildKeys() {
  const { mode, octave, expressive, key: override } = model.keys;
  const key = effectiveKey();
  const form = deviceForm();
  const canExpress = track()?.mpe === true && mode !== 'Chords';
  const base = 12 * (octave + 1);
  const heading = node('div', undefined, 'section-bar keys-bar');
  heading.append(node('h2', 'Keys'));
  const modes = node('div', undefined, 'keys-modes');
  modes.setAttribute('role', 'group');
  modes.setAttribute('aria-label', 'Keys mode');
  for (const choice of keysModes) {
    const toggle = button(choice, () => changeKeysPrefs({ mode: choice }));
    toggle.setAttribute('aria-pressed', String(choice === mode));
    modes.append(toggle);
  }
  heading.append(modes);
  const chooser = node('select');
  chooser.setAttribute('aria-label', 'Key');
  chooser.append(new Option('', ''));
  for (let i = 0; i < 24; i++) {
    const option = { root: i % 12, minor: i >= 12 };
    const selected = override?.root === option.root && override.minor === option.minor;
    chooser.append(new Option((selected ? 'Phone · ' : '') + keyName(option), String(i)));
  }
  chooser.value = override ? String(override.root + (override.minor ? 12 : 0)) : '';
  chooser.addEventListener('change', () => {
    const i = Number(chooser.value);
    changeKeysPrefs({ key: chooser.value === '' ? null : { root: i % 12, minor: i >= 12 } });
  });
  heading.append(chooser);
  if (canExpress) {
    const toggle = button('Expressive', () => changeKeysPrefs({ expressive: !expressive }));
    toggle.setAttribute('aria-pressed', String(expressive));
    heading.append(toggle);
  }
  const octaveControls = node('div', undefined, 'keys-octave');
  const down = button('−', () => changeKeysPrefs({ octave: octave - 1 }));
  down.setAttribute('aria-label', 'Octave down');
  down.disabled = octave === 0;
  const up = button('+', () => changeKeysPrefs({ octave: octave + 1 }));
  up.setAttribute('aria-label', 'Octave up');
  up.disabled = octave === 7;
  octaveControls.append(down, node('span', `Oct ${octave}`), up);
  heading.append(octaveControls);

  const grid = node('div', undefined, 'keys-play');
  grid.setAttribute('role', 'group');
  grid.setAttribute('aria-label', mode);
  const scale = key.minor ? minor : major;
  const noteAt = degree => base + key.root + scale[degree % 7] + 12 * Math.floor(degree / 7);
  if (mode === 'Keyboard') {
    grid.classList.add('keys-piano');
    const count = form === 'portrait' ? 8 : form === 'landscape' ? 11 : 15;
    const width = 0.62 / count * 100;
    for (let i = 0; i < count; i++) {
      const pitch = base + major[i % 7] + 12 * Math.floor(i / 7);
      const white = noteButton(i % 7 === 0 ? title(pitch) : '', 'keys-white', [pitch], keysVelocity);
      white.setAttribute('aria-label', title(pitch));
      grid.append(white);
      if (i < count - 1 && [0, 1, 3, 4, 5].includes(i % 7)) {
        const black = noteButton('', 'keys-black', [pitch + 1], keysVelocity);
        black.setAttribute('aria-label', title(pitch + 1));
        black.style.left = `${(i + 1) / count * 100 - width / 2}%`;
        black.style.width = `${width}%`;
        grid.append(black);
      }
    }
  } else if (mode === 'Scale') {
    grid.classList.add('keys-grid');
    const cols = form === 'portrait' ? 5 : 8;
    grid.style.gridTemplateColumns = `repeat(${cols}, minmax(0, 1fr))`;
    for (let row = (form === 'landscape' ? 4 : 6) - 1; row >= 0; row--) {
      for (let col = 0; col < cols; col++) {
        const degree = row * 3 + col;
        const pitch = noteAt(degree);
        const tonic = degree % 7 === 0;
        const cell = noteButton(tonic ? title(pitch) : noteNames[pitch % 12],
          tonic ? 'keys-tonic' : '', [pitch], keysVelocity);
        cell.setAttribute('aria-label', title(pitch));
        grid.append(cell);
      }
    }
  } else {
    grid.classList.add('keys-grid', 'keys-chords');
    grid.style.gridTemplateColumns = `repeat(${form === 'portrait' ? 2 : 7}, minmax(0, 1fr))`;
    const numerals = ['i', 'ii', 'iii', 'iv', 'v', 'vi', 'vii'];
    for (let degree = 0; degree < 7; degree++) {
      const root = noteAt(degree);
      const third = noteAt(degree + 2);
      const fifth = noteAt(degree + 4);
      const quality = third - root === 4 ? '' : fifth - root === 6 ? '°' : 'm';
      const roman = quality === '' ? numerals[degree].toUpperCase() : numerals[degree] + (quality === '°' ? '°' : '');
      const name = (key.minor ? noteNames : flatNames)[root % 12] + quality;
      const chord = noteButton('', 'keys-chord', [root, third, fifth], keysVelocity);
      chord.append(node('span', roman), node('strong', name));
      grid.append(chord);
    }
  }
  bindKeysPointers(grid, canExpress && expressive, mode === 'Keyboard');
  surface.append(heading, grid);
  if (canExpress && expressive) surface.append(node('p', 'Slide sideways to bend, up and down for timbre.', 'keys-hint'));
  else if (form === 'portrait' && mode === 'Keyboard') {
    surface.append(node('p', 'Turn the phone sideways for 1.5 octaves.', 'keys-hint'));
  }
}

function bindKeysPointers(grid, expressive, keyboard) {
  const targetAt = element => {
    const target = element?.closest('[data-pitch], [data-chord]');
    return target && grid.contains(target) && !target.disabled ? target : null;
  };
  grid.addEventListener('pointerdown', event => {
    if (event.button !== 0 || !live()) return;
    event.preventDefault();
    try { grid.setPointerCapture(event.pointerId); } catch { /* Synthetic pointers cannot be captured. */ }
    const id = `p${event.pointerId}`;
    const target = targetAt(event.target);
    const pointer = { target };
    keyPointers.set(id, pointer);
    if (!target) return;
    noteOn(id, targetPitches(target), keysVelocity, target);
    if (!expressive || !presses.has(id)) return;
    const rect = target.getBoundingClientRect();
    const white = target.classList.contains('keys-black') ? grid.querySelector('.keys-white') : target;
    pointer.touch = {
      pitch: Number(target.dataset.pitch), x: event.clientX,
      width: Math.max(8, white.getBoundingClientRect().width), semitones: keyboard ? 12 / 7 : 2,
      top: rect.top, height: Math.max(8, rect.height), pressure: event.pressure, force: false,
    };
    expressKey(pointer.touch, event, true);
  });
  grid.addEventListener('pointermove', event => {
    const id = `p${event.pointerId}`;
    const pointer = keyPointers.get(id);
    if (!pointer) return;
    if (pointer.touch) {
      expressKey(pointer.touch, event, false);
      return;
    }
    const target = targetAt(document.elementFromPoint(event.clientX, event.clientY));
    if (target === pointer.target) return;
    noteOff(id);
    pointer.target = target;
    if (target) noteOn(id, targetPitches(target), keysVelocity, target);
  });
  grid.addEventListener('lostpointercapture', releaseKeyPointer);
}

function releaseKeyPointer(event) {
  const id = `p${event.pointerId}`;
  keyPointers.delete(id);
  noteOff(id);
}

function slideBend(steps, semitones) {
  const dead = 0.2;
  const bend = Math.sign(steps) * Math.max(0, Math.abs(steps) - dead) * semitones / (semitones - dead);
  return Math.max(-24, Math.min(24, bend));
}

function queueNoteExpression(pitch, dimension, value) {
  if (!Number.isFinite(value)) return;
  noteExpression.set(pitch * 4 + dimension, Math.round(value * 1000) / 1000);
  if (noteExpressionFrame !== undefined) return;
  noteExpressionFrame = requestAnimationFrame(() => {
    noteExpressionFrame = undefined;
    const held = heldPitches();
    for (const [key, v] of noteExpression) {
      const p = key >> 2;
      if (held.includes(p)) send({ t: 'x', p, d: key & 3, v });
    }
    noteExpression.clear();
  });
}

function expressKey(touch, event, first) {
  const clamp = (value, low, high) => Math.max(low, Math.min(high, value));
  const { pitch, x, width, semitones, top, height } = touch;
  if (!first) {
    const steps = (event.clientX - x) / width * semitones;
    queueNoteExpression(pitch, 0, slideBend(steps, semitones));
  }
  queueNoteExpression(pitch, 2, clamp(1 - (event.clientY - top) / height, 0, 1));
  const pressure = event.pressure;
  if (first ? ![0, 0.5, 1].includes(pressure) : pressure !== touch.pressure) touch.force = true;
  if (touch.force) queueNoteExpression(pitch, 1, clamp(pressure, 0, 1));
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
  const macro = message.t === 'mac';
  input.step = macro ? 'any' : '.01';
  input.disabled = !canControl();
  const sendPhase = ph => {
    if (input.disabled || (macro && !input.isConnected)) return false;
    const v = Number(input.value);
    if (macro && macros()?.k[message.i]?.map) {
      model.mappedPositions[message.i] = v;
      const text = Math.round(v * 100) + '%';
      input.setAttribute('aria-valuetext', text);
      input.closest('.macro-row').querySelector('output').textContent = text;
    }
    return edit({ ...message, v, ph });
  };
  if (macro) bindMacroDial(holder, input, sendPhase);
  else bindFader(holder, input, sendPhase);
  input.addEventListener('input', () => {
    if (macro) drawDial(input);
    else showFader(input);
    const gesture = [...gestures.values()].find(gesture => gesture.input === input);
    if (gesture?.blocked) {
      updateSurface();
    } else if (gesture) {
      sendPhase(0);
    } else if (sendPhase(1)) {
      sendPhase(2);
    }
  });
  return [holder, input];
}

function drawDial(input) {
  input.parentElement.style.setProperty('--sweep', Number(input.value) * 270 + 'deg');
}

// Keep the native range for focus, keyboards and assistive technology. Pointer
// motion is relative, so touching the control never jumps to an absolute position.
function bindDrag(handle, input, { sendPhase, begin, travel, show }) {
  handle.append(input);
  handle.addEventListener('pointerdown', event => {
    if (event.button !== 0) return;
    event.preventDefault();
    if (input.disabled || begin?.() || !sendPhase(1)) return;
    input.focus({ preventScroll: true });
    if (event.isTrusted) handle.setPointerCapture(event.pointerId);
    gestures.set(event.pointerId, {
      input, sendPhase, x: event.clientX, y: event.clientY, start: Number(input.value), last: -Infinity,
    });
  });
  handle.addEventListener('pointermove', event => {
    const drag = gestures.get(event.pointerId);
    if (drag?.input !== input || drag.blocked) return;
    input.value = Math.round((drag.start + travel(drag, event)) * 10000) / 10000;
    show(input);
    const now = performance.now();
    if (now - drag.last >= 30) {
      drag.last = now;
      sendPhase(0);
    }
  });
  handle.addEventListener('lostpointercapture', event => finishGesture(event.pointerId, true));
}

function bindMacroDial(holder, input, sendPhase) {
  const dial = node('span', undefined, 'macro-dial');
  holder.append(dial);
  bindDrag(dial, input, {
    sendPhase, show: drawDial,
    begin: () => gestures.size > 0,
    travel: (drag, event) => (drag.y - event.clientY) / 200,
  });
}

// A second tap within 300 ms resets the fader, as in Nota's Mixer.svelte.
function bindFader(holder, input, sendPhase) {
  const fader = node('span', undefined, 'fader');
  const range = input.max - input.min;
  let tapped = -Infinity;
  const value = node('span', undefined, 'fader-value');
  faderValues.set(input, value);
  holder.append(fader, value);
  bindDrag(fader, input, {
    sendPhase, show: showFader,
    begin() {
      if ([...gestures.values()].some(gesture => gesture.input === input)) return true;
      const now = performance.now();
      const again = now - tapped < 300;
      tapped = again ? -Infinity : now;
      if (again) {
        input.value = input.min < 0 ? 0 : 1;
        showFader(input);
        sendPhase(2);
      }
      return again;
    },
    travel: (drag, event) => (event.clientX - drag.x) / fader.getBoundingClientRect().width * range,
  });
}

// Decibels and pan positions as Nota's fmt.ts writes them.
function faderText(input) {
  const value = Number(input.value);
  if (input.min < 0) {
    return Math.abs(value) < .01 ? 'C' : (value < 0 ? 'L' : 'R') + Math.round(Math.abs(value) * 50);
  }
  if (value < 1e-4) return '−∞';
  const decibels = 20 * Math.log10(value);
  if (Math.abs(decibels) < .05) return '0.0';
  return (decibels > 0 ? '+' : '−') + Math.abs(decibels).toFixed(1);
}

function showFader(input) {
  const text = faderText(input);
  const line = faderValues.get(input);
  if (line.textContent === text) return;
  line.textContent = text;
  input.setAttribute('aria-valuetext', input.min < 0 ? text : `${text} dB`);
}

function finishGesture(pointer, release) {
  const gesture = gestures.get(pointer);
  if (!gesture) return;
  gestures.delete(pointer);
  if (release && !gesture.blocked) gesture.sendPhase(2);
  if (macroPageWaits && !gestures.size) queueMicrotask(refresh);
}

function finishGestures(release, keepTiltRequest = false) {
  clearTapPresses();
  for (const pointer of gestures.keys()) finishGesture(pointer, release);
  if (!keepTiltRequest || xyMotion?.kind !== 'tilt-request') finishXy(release);
}

function syncRange(input, value) {
  if (input && Number.isFinite(value) && ![...gestures.values()].some(g => g.input === input && !g.blocked)) {
    input.value = value;
  }
}

const clampXy = value => Math.min(1, Math.max(0, value));
const xyShape = xy => JSON.stringify([xy?.ok, xy?.auto, ...[xy?.x, xy?.y].map(axis =>
  [axis?.n, axis?.d, axis?.map, axis?.tilt])]);
const xyReady = () => model.xy && xyRevision === model.project?.rev &&
  (model.xy.ok || model.learn || [model.xy.x, model.xy.y].some(axis => axis?.map || axis?.tilt));
// An edit elsewhere leaves a finger that is already down on its parameters.
const canMoveXy = () => canControl() && model.screen === 'XY' && !xySelection && (xyMotion && model.xy ? true : xyReady());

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

function editXy(phase, [x, y], axis, source = 'xy') {
  return canMoveXy() && edit({ t: 'xy', v: x, v2: y, ph: phase, s: source, i: axis });
}

const tiltActive = () => xyMotion?.kind === 'tilt' || xyMotion?.kind === 'tilt-request';

async function toggleTilt() {
  if (tiltActive()) return finishXy(true);
  const orientation = window.DeviceOrientationEvent;
  if (!canMoveXy() || xyMotion?.kind === 'drag' || !window.isSecureContext || !orientation) return;
  const request = { kind: 'tilt-request' };
  xyMotion = request;
  updateXy();
  let granted = true;
  try {
    if (typeof orientation.requestPermission === 'function') {
      granted = (await orientation.requestPermission()) === 'granted';
    }
  } catch {
    granted = false;
  }
  if (xyMotion !== request) return;
  if (!granted || document.hidden || !canMoveXy()) {
    finishXy(false);
    if (!granted) notice('Motion access was denied.');
    return;
  }

  const motion = { kind: 'tilt', axis: 0, lastSend: -Infinity, began: false };
  let base;
  const sample = ({ beta, gamma }) => {
    if (xyMotion !== motion || !canMoveXy() || !Number.isFinite(beta) || !Number.isFinite(gamma)) return;
    const angle = ((window.screen?.orientation?.angle ?? window.orientation ?? 0) % 360 + 360) % 360;
    const [lr, fb] = angle === 90 ? [beta, -gamma] : angle === 270 ? [-beta, gamma] : [gamma, beta];
    if (base?.angle !== angle) base = { lr, fb, angle };
    xyPoint = [clampXy(.5 + (lr - base.lr) / 60), clampXy(.5 - (fb - base.fb) / 50)];
    const now = performance.now();
    if (model.learn && !motion.began) {
      // Calibrate first. Small sensor variations must not bind an axis.
      const dx = Math.abs(xyPoint[0] - .5), dy = Math.abs(xyPoint[1] - .5);
      if (Math.max(dx, dy) < .05) return;
      motion.axis = dx >= dy ? 1 : 2;
    }
    if (now - motion.lastSend >= 30) {
      if (!editXy(motion.began ? 0 : 1, xyPoint, motion.axis, 'tilt')) return finishXy(false);
      motion.began = true;
      motion.lastSend = now;
    }
    updateXy();
  };
  motion.stop = () => window.removeEventListener('deviceorientation', sample);
  xyMotion = motion;
  window.addEventListener('deviceorientation', sample);
  updateXy();
}

// Return takes the parameter home with the point, as Nota's XY.svelte. It stays one gesture.
function glideHome({ home, axis }) {
  const glide = { kind: 'return', home, axis, lastSend: performance.now() };
  xyMotion = glide;
  const step = () => {
    if (xyMotion !== glide) return;
    xyPoint = xyPoint.map((value, i) => value + (home[i] - value) * .2);
    if (xyPoint.reduce((distance, value, i) => distance + Math.abs(home[i] - value), 0) < .003) {
      finishXy(true);
      return;
    }
    const now = performance.now();
    if (now - glide.lastSend >= 30) {
      glide.lastSend = now;
      editXy(0, xyPoint, axis);
    }
    requestAnimationFrame(step);
    updateXy();
  };
  requestAnimationFrame(step);
}

function finishXy(release, glide = false) {
  const motion = xyMotion;
  if (!motion) return;
  xyMotion = undefined;
  if (motion.kind === 'return') {
    if (release) editXy(2, motion.home, motion.axis);
    xyPoint = motion.home;
  }
  if (motion.kind === 'tilt') {
    motion.stop();
    if (release && motion.began) editXy(2, xyPoint, motion.axis, 'tilt');
  }
  if (motion.kind === 'drag' && release && !motion.waiting) {
    if (phone.xyHold || motion.axis !== 0) {
      editXy(2, xyPoint, motion.axis);
    } else if (glide) {
      glideHome(motion);
    } else {
      editXy(2, motion.home, motion.axis);
      xyPoint = motion.home;
    }
  }
  updateXy();
}

function startXy(event, point, axis) {
  // A touch during the glide starts from the place the point was going to.
  if (event.button === 0 && xyMotion?.kind === 'return') finishXy(true);
  const waiting = axis === 0 && Boolean(model.learn);
  if (event.button !== 0 || xyMotion?.kind === 'drag' || tiltActive() || point.some(value => !Number.isFinite(value)) ||
      (!waiting && !editXy(1, point, axis))) return false;
  xyMotion = {
    kind: 'drag', pointer: event.pointerId, axis, pad: axis === 0, waiting, x: event.clientX, y: event.clientY,
    home: xyPoint, lastSend: performance.now(),
  };
  xyPoint = point;
  updateXy();
  return true;
}

function moveXy(point, event) {
  if (point.some(value => !Number.isFinite(value))) return;
  const now = performance.now();
  if (xyMotion.waiting) {
    const dx = Math.abs(event.clientX - xyMotion.x), dy = Math.abs(event.clientY - xyMotion.y);
    if (Math.max(dx, dy) < 14) return;
    xyMotion.axis = dx >= dy ? 1 : 2;
    if (!editXy(1, point, xyMotion.axis)) return finishXy(false);
    xyMotion.waiting = false;
    xyMotion.lastSend = now;
  }
  xyPoint = point;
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
    if (xyMotion?.pointer === event.pointerId && xyMotion.pad && pad.isConnected) moveXy(pointAt(event), event);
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
      if (!canMoveXy() || tiltActive()) return updateXy();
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
    if (knob?.tilt) row.append(node('small', 'Tilt · ' + knob.tilt));
    else if (knob) row.append(node('small', knob.map ? 'Mapped in NDMS' : knob.d ?? 'Not assigned'));
    panel.append(row);
  }

  const modes = node('div', undefined, 'xy-modes');
  for (const [label, hold] of [['Hold', true], ['Return', false]]) {
    const mode = button(label, () => {
      if (!canMoveXy() || xyMotion?.kind === 'drag' || tiltActive()) return;
      finishXy(true);
      keepPhone({ xyHold: hold });
      updateXy();
    });
    mode.dataset.xyHold = String(hold);
    modes.append(mode);
  }
  const tilt = button('Tilt', toggleTilt);
  tilt.dataset.xyTilt = '';
  modes.append(tilt);
  const help = node('p', undefined, 'empty xy-help');
  panel.append(modes, help);
  if (!window.isSecureContext) {
    panel.append(node('p', 'Tilt needs a secure (HTTPS) page, which NDMS on a local network can’t offer yet.', 'empty'));
  }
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
  const finger = enabled && !tiltActive();
  pad.classList.toggle('moving', xyMotion?.kind === 'drag' || xyMotion?.kind === 'tilt');
  pad.classList.toggle('unavailable', !enabled);

  for (const input of surface.querySelectorAll('[data-xy-axis]')) {
    const index = Number(input.dataset.xyAxis);
    const knob = index ? model.xy?.y : model.xy?.x;
    const value = xyPoint[index];
    const text = !knob?.map && !xyMotion && value === knob?.v && knob.txt ? knob.txt : `${Math.round(value * 100)}%`;
    input.disabled = !finger;
    input.setAttribute('aria-disabled', String(!finger));
    input.value = String(Math.round(value * 100));
    input.setAttribute('aria-valuetext', text);
    input.closest('label').querySelector('.xy-value').textContent = text;
  }
  for (const mode of surface.querySelectorAll('[data-xy-hold]')) {
    mode.disabled = !finger || xyMotion?.kind === 'drag';
    mode.setAttribute('aria-disabled', String(mode.disabled));
    mode.setAttribute('aria-pressed', String(phone.xyHold === (mode.dataset.xyHold === 'true')));
  }
  const tilt = surface.querySelector('[data-xy-tilt]');
  if (tilt) {
    tilt.disabled = !enabled || xyMotion?.kind === 'drag' || !window.isSecureContext || !window.DeviceOrientationEvent;
    tilt.setAttribute('aria-pressed', String(xyMotion?.kind === 'tilt'));
    tilt.title = !window.isSecureContext ? 'Tilt requires a secure connection.'
      : !window.DeviceOrientationEvent ? 'This browser does not provide motion sensors.' : '';
  }
  surface.querySelector('.xy-help').textContent = !model.xy || xyRevision !== model.project?.rev ? 'Waiting for XY controls…'
    : !xyReady() ? 'This track has no Auto Filter or Nota Flux XY controls.'
    : !enabled ? 'The host allows this device to play notes only.'
    : model.learn ? 'Learn · ' + model.learn + ' · Move one axis to assign it.'
    : model.xy.auto ? 'Recording automation'
    : tiltActive() ? 'Tilt moves the point. Tap Tilt again to apply it.'
    : phone.xyHold ? 'The pad previews while you drag and applies the point on release.'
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
  const label = busy && owner ? `${owner} has it` : '';
  if (held.textContent !== label) held.textContent = label;
}

function syncFader(input, value, connection) {
  if (!input) return;
  const busy = Boolean(connection && connection !== model.connection);
  input.disabled = busy || !canControl();
  if (busy) {
    for (const gesture of gestures.values()) {
      if (gesture.input === input) gesture.blocked = true;
    }
  }
  syncRange(input, value);
  showFader(input);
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
  const trackMap = sceneTracks();
  const groups = new Set(model.mix.ch.map(([id]) => id).filter(id => trackMap.get(id)?.kind === 'group'));
  for (const [id] of model.mix.ch) {
    const track = trackMap.get(id);
    if (track && !groupTrackVisible(track, trackMap, groups)) continue;
    const row = node('div', undefined, 'mix-row');
    row.dataset.mix = id;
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
    const heading = groups.has(id) ? foldGroupButton(track) : node('strong', name);
    row.append(heading, volume, pan, mixReadout(name), toggles);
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

function restoreSessionGrid() {
  try {
    const saved = localStorage.getItem(sessionGridStorage);
    if (saved === 'down' || saved === 'across') return saved;
  } catch { /* Defaults suffice. */ }
  return 'nota';
}

function restoreOpenGroups() {
  try {
    const saved = JSON.parse(localStorage.getItem(openGroupsStorage));
    if (Array.isArray(saved)) return new Set(saved.filter(Number.isSafeInteger));
  } catch { /* Groups start folded. */ }
  return new Set();
}

function foldGroupButton({ id, name }) {
  const control = button(name, () => toggleTrackGroup(id));
  control.dataset.trackGroup = String(id);
  control.setAttribute('aria-expanded', String(model.openGroups.has(id)));
  return control;
}

function toggleTrackGroup(id) {
  if (!live()) return;
  if (model.screen === 'Mixer') finishGestures(true);
  if (model.openGroups.has(id)) model.openGroups.delete(id);
  else model.openGroups.add(id);
  try { localStorage.setItem(openGroupsStorage, JSON.stringify([...model.openGroups])); } catch { /* Keep in memory. */ }
  refresh();
}

function showSessionGrid() {
  const layout = scenesAcross() ? 'A scene per column, a track per row' : 'A scene per row, a track per column';
  byId('session-grid-caption').textContent = model.sessionGrid === 'nota' ? `${layout}, as NDMS shows it` : layout;
}

function bindSessionGrid(select) {
  select.value = model.sessionGrid;
  select.addEventListener('change', () => {
    model.sessionGrid = ['down', 'across'].includes(select.value) ? select.value : 'nota';
    try { localStorage.setItem(sessionGridStorage, model.sessionGrid); } catch { /* Keep in memory. */ }
    refresh();
  });
}

const scenesAcross = () => model.sessionGrid === 'across' ||
  (model.sessionGrid === 'nota' && model.scene?.ax === 'across');
const sceneRows = () => new Map((model.scene?.tr ?? []).map(row => [row.id, row]));
const sceneTracks = () => new Map((model.project?.tracks ?? []).map(track => [track.id, track]));

function groupTrackVisible(track, tracks, groups) {
  const ancestors = new Set([track.id]);
  for (let parent = track.grp; parent > 0 && !ancestors.has(parent); parent = tracks.get(parent)?.grp) {
    if (groups.has(parent) && !model.openGroups.has(parent)) return false;
    ancestors.add(parent);
  }
  return true;
}

function sceneLanes(rows, tracks) {
  const groups = new Set([...rows.values()].filter(row =>
    Array.isArray(row.k) && tracks.get(row.id)?.kind === 'group').map(row => row.id));
  return [...rows.values()].filter(row => groups.has(row.id) || (tracks.has(row.id) && playable(tracks.get(row.id))))
    .flatMap(row => {
      const track = tracks.get(row.id);
      if (!groupTrackVisible(track, tracks, groups)) return [];
      const members = groups.has(row.id)
        ? [...new Set(row.k.filter(id => rows.has(id) && tracks.has(id) && playable(tracks.get(id))))]
        : null;
      return [{ track, members }];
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
    return queued() && edit(cancel);
  }));
  return control;
}

const sceneSlots = new Map();
const previewInputs = new WeakMap();
const clipResize = typeof ResizeObserver === 'function' ? new ResizeObserver(entries => {
  for (const { target } of entries) drawClip(target);
}) : null;
const clipKey = (id, index) => `${id}:${index}`;
const boundedInt = (number, min, max) => Number.isInteger(number) && min <= number && number <= max;

function pruneClips() {
  if (!model.clips.size) return;
  const tracks = new Set(model.project.tracks.map(track => track.id));
  const count = model.project.scenes ?? model.scene?.n ?? 0;
  for (const [key, clip] of model.clips) {
    if (!tracks.has(clip.id) || clip.i >= count) model.clips.delete(key);
  }
}

function readClips(message) {
  const changed = new Set();
  if (!Array.isArray(message.s) || message.s.length > 64) return changed;
  if (message.all === true) {
    for (const key of model.clips.keys()) changed.add(key);
    model.clips.clear();
  }
  const ids = new Set(model.project.tracks.filter(playable).map(track => track.id));
  const count = model.project.scenes ?? model.scene?.n ?? 0;
  for (const clip of message.s) {
    if (!Number.isSafeInteger(clip?.id) || !boundedInt(clip.i, 0, count - 1)) continue;
    const key = clipKey(clip.id, clip.i);
    if (clip.k === 'x') {
      if (model.clips.delete(key)) changed.add(key);
      continue;
    }
    if (!ids.has(clip.id) || typeof clip.nm !== 'string' || clip.nm.length > 160 ||
        !validColor(clip.col)) continue;
    const notes = clip.k === 'n' && Array.isArray(clip.n) && clip.n.length <= 128 &&
      clip.n.every(note => Array.isArray(note) && note.length === 3 && boundedInt(note[0], 0, 63) &&
        boundedInt(note[1], 1, 64 - note[0]) && boundedInt(note[2], 0, 127));
    const peaks = clip.k === 'p' && Array.isArray(clip.p) && clip.p.length <= 48 &&
      clip.p.every(peak => boundedInt(peak, 0, 99));
    if (notes || peaks) {
      model.clips.set(key, clip);
      changed.add(key);
    }
  }
  return changed;
}

function drawClip(canvas) {
  const input = previewInputs.get(canvas);
  const { width, height } = canvas.getBoundingClientRect();
  if (!input || width <= 0 || height <= 0) return;
  const style = getComputedStyle(canvas);
  const ink = style.color;
  const radius = parseFloat(style.getPropertyValue('--radius-fine')) / 2 || 0;
  const dpr = window.devicePixelRatio || 1;
  if (input.width === width && input.height === height && input.dpr === dpr &&
      input.ink === ink && input.radius === radius) return;
  Object.assign(input, { width, height, dpr, ink, radius });
  canvas.width = Math.round(width * dpr);
  canvas.height = Math.round(height * dpr);
  const ctx = canvas.getContext('2d');
  if (!ctx) return;
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.fillStyle = ink;
  const bar = (x, y, w, h) => {
    if (radius > 0 && typeof ctx.roundRect === 'function') {
      ctx.beginPath();
      ctx.roundRect(x, y, w, h, Math.min(radius, w / 2, h / 2));
      ctx.fill();
    } else {
      ctx.fillRect(x, y, w, h);
    }
  };
  const { clip } = input;
  if (clip.k === 'n') {
    const pitches = clip.n.map(([, , pitch]) => pitch);
    const low = Math.min(...pitches), high = Math.max(...pitches);
    const noteHeight = Math.min(3, height);
    for (const [start, length, pitch] of clip.n) {
      bar(start * width / 64, (high - pitch) / Math.max(1, high - low) * (height - noteHeight),
        Math.max(1.5, length * width / 64), noteHeight);
    }
  } else {
    const step = width / clip.p.length;
    for (const [index, peak] of clip.p.entries()) {
      const h = Math.max(1, peak * height / 99);
      bar(index * step, (height - h) / 2, Math.max(1, step * .62), h);
    }
  }
}

function paintClip(slot, clip, state, color, themeChanged) {
  let canvas = slot.querySelector('canvas');
  if (!(clip?.n?.length || clip?.p?.length)) {
    if (canvas) {
      clipResize?.unobserve(canvas);
      canvas.remove();
    }
    return;
  }
  if (!canvas) {
    canvas = node('canvas', undefined, 'clip-preview');
    canvas.setAttribute('aria-hidden', 'true');
    slot.lastElementChild.append(canvas);
    clipResize?.observe(canvas);
  }
  const previous = previewInputs.get(canvas);
  if (previous?.clip !== clip || previous.state !== state || previous.color !== color) {
    previewInputs.set(canvas, { clip, state, color });
  } else if (!themeChanged) {
    return;
  }
  drawClip(canvas);
}

function clipLength(beats) {
  if (!Number.isFinite(beats) || beats <= 0) return '';
  const bars = beats / 4;
  if (Number.isInteger(bars)) return bars === 1 ? '1 bar' : `${bars} bars`;
  return beats === 1 ? '1 beat' : `${Math.round(beats * 100) / 100} beats`;
}

function sceneColor(control, property, color) {
  if (validColor(color)) control.style.setProperty(property, color);
  else control.style.removeProperty(property);
}

function setSceneState(slot, id, index, state, queued) {
  slot.dataset.state = state;
  slot.dataset.queued = String(queued);
  slot.disabled = !canControl() || !state;
  slot.setAttribute('aria-pressed', String(queued || state >= 2));
  slot.setAttribute('aria-current', String(model.scene?.sel?.id === id && model.scene.sel.i === index));
  slot.title = queued ? 'Hold to cancel' : '';
}

function updateSceneSlot(slot, rows, tracks, themeChanged) {
  const id = Number(slot.dataset.slot);
  const index = Number(slot.dataset.row);
  const entry = rows.get(id);
  const track = tracks.get(id);
  const [state, beats, progress] = entry?.c?.[index] ?? [0, 0, 0];
  const queued = slotQueued(entry, index);
  const clip = state ? model.clips.get(clipKey(id, index)) : undefined;
  const name = clip?.nm || track.name;
  const label = queued ? 'Queued' : slotLabels[state] ?? 'Empty';
  const caption = slot.firstElementChild;
  const title = state ? name : '';
  if (caption.textContent !== title) caption.textContent = title;
  slot.setAttribute('aria-label', `${name} · ${label}`);
  const length = state === 4 || state === 5 ? 'Rec' : state ? clipLength(clip?.len ?? beats) : '';
  const detail = caption.nextElementSibling;
  if (detail.textContent !== length) detail.textContent = length;
  slot.setAttribute('aria-description', [length, queued && 'Hold to cancel'].filter(Boolean).join('. '));
  const color = clip?.col ?? track.color;
  sceneColor(slot, '--clip-color', color);
  sceneColor(slot, '--clip-ink', validColor(color) ? remoteTheme.trackInk(color) : null);
  const fill = state === 3 && Number.isFinite(progress) ? Math.min(1, Math.max(0, progress)) : 0;
  slot.style.setProperty('--clip-progress', `${fill * 100}%`);
  setSceneState(slot, id, index, state, queued);
  paintClip(slot, clip, state, color, themeChanged);
}

function updateGroupSlot(slot, rows, tracks) {
  const id = Number(slot.dataset.slot);
  const index = Number(slot.dataset.row);
  const bars = slot.children[1].children;
  let count = 0, playing = false, queued = false;
  for (const bar of bars) {
    const member = Number(bar.dataset.member);
    const row = rows.get(member);
    const state = row?.c?.[index]?.[0] ?? 0;
    if (state) count++;
    if (state === 3) playing = true;
    if (slotQueued(row, index)) queued = true;
    bar.dataset.state = state;
    sceneColor(bar, '--member-color', tracks.get(member)?.color);
  }
  slot.firstElementChild.textContent = count ? `${count} of ${bars.length}` : '';
  slot.setAttribute('aria-label', `${tracks.get(id).name} · scene ${index + 1}: ${count} of ${bars.length} tracks${playing ? ', playing' : ''}${queued ? ', queued' : ''}`);
  setSceneState(slot, id, index, playing ? 3 : count ? 1 : 0, queued);
  if (rows.get(id).partial) {
    slot.disabled = true;
    slot.title = 'Some group tracks are unavailable on this remote';
  }
  slot.setAttribute('aria-description', slot.title);
}

function buildScenes() {
  surface.append(node('h2', 'Scenes'));
  const session = model.scene;
  if (!session?.n) {
    surface.append(node('p', 'No scenes from the host.', 'empty'));
    return;
  }
  const rows = sceneRows();
  const trackMap = sceneTracks();
  const lanes = sceneLanes(rows, trackMap);
  const across = scenesAcross();
  const scroll = node('div', undefined, 'scene-scroll');
  const grid = node('div', undefined, 'scene-grid');
  grid.dataset.axis = across ? 'across' : 'down';
  const columns = across ? session.n : lanes.length;
  grid.style.gridTemplateColumns = columns ? `8rem repeat(${columns}, minmax(7.5rem, 1fr))` : '8rem';

  function place(control, row, column, pin = '') {
    const cell = node('div', undefined, `scene-cell ${pin}`);
    cell.style.gridArea = `${row + 1} / ${column + 1}`;
    cell.append(control);
    grid.append(cell);
    return cell;
  }

  const stopAll = sceneButton('Stop clips', { t: 'stopAll' });
  place(across ? stopAll : node('span', 'Scene'), 0, 0, 'scene-top scene-left');
  for (let i = 0; i < session.n; i++) {
    const launch = sceneButton(`Scene ${i + 1}`, { t: 'scene', i },
      () => sceneQueued(i), { t: 'cancelScene', i });
    launch.dataset.scene = i;
    place(launch, across ? 0 : i + 1, across ? i + 1 : 0, across ? 'scene-top' : 'scene-left');
  }

  for (const [laneIndex, { track, members }] of lanes.entries()) {
    const { id, name } = track;
    const lane = laneIndex + 1;
    const header = members ? foldGroupButton(track) : node('span', name);
    header.className = 'scene-track-name';
    sceneColor(header, '--track-color', track.color);
    const head = place(header, across ? lane : 0, across ? 0 : lane, across ? 'scene-left' : 'scene-top');
    if (!members || (members.length && !rows.get(id).partial)) {
      const stop = sceneButton(`Stop ${name}`, { t: 'stopSlot', id });
      if (across) head.append(stop);
      else place(stop, session.n + 1, lane, 'scene-bottom');
    }
    for (let i = 0; i < session.n; i++) {
      const targets = members ?? [id];
      const queued = () => targets.some(member => slotQueued(model.scene?.tr.find(row => row.id === member), i));
      const slot = sceneButton('', { t: 'launch', id, i }, queued, { t: 'cancel', id, i });
      slot.dataset.slot = id;
      slot.dataset.row = i;
      slot.append(node('span', undefined, 'clip-name'));
      if (members) {
        slot.classList.add('scene-group-slot');
        sceneColor(slot, '--clip-color', track.color);
        const bars = node('span', undefined, 'scene-bars');
        bars.setAttribute('aria-hidden', 'true');
        for (const id of members) {
          const bar = node('span');
          bar.dataset.member = id;
          bars.append(bar);
        }
        slot.append(bars);
      } else {
        slot.append(node('span', undefined, 'clip-length'), node('span', undefined, 'clip-picture'));
      }
      sceneSlots.set(clipKey(id, i), slot);
      place(slot, across ? lane : i + 1, across ? i + 1 : lane);
    }
  }
  if (!across) place(stopAll, session.n + 1, 0, 'scene-bottom scene-left');
  scroll.append(grid);
  surface.append(scroll);
}

const macroWidth = 128;
const macroHeight = 48;
const macroPitch = 4;
const paintedMacros = new WeakMap();
const fullscreenCanvas = makeMacroDisplay('macro-fullscreen-display');
byId('macro-fullscreen-picture').append(fullscreenCanvas);

function makeMacroDisplay(className) {
  const canvas = node('canvas', undefined, className);
  canvas.width = macroWidth * macroPitch;
  canvas.height = macroHeight * macroPitch;
  canvas.setAttribute('role', 'img');
  canvas.setAttribute('aria-label', 'Device display');
  canvas.hidden = true;
  return canvas;
}

function matchesMacroPage(frame) {
  const macro = macros();
  return frame && macro && frame.id === macro.id && frame.di === macro.di && frame.pg === macro.pg;
}

function readMacroFrame(packet) {
  const size = macroWidth * macroHeight;
  if (packet.w !== macroWidth || packet.h !== macroHeight || packet.bpp !== 4 ||
      packet.enc !== 'rle4' || typeof packet.f !== 'string' || packet.f.length > size / 3 * 4) return null;
  let runs;
  try {
    runs = atob(packet.f);
  } catch {
    return null;
  }
  const dots = new Uint8Array(size);
  let offset = 0;
  for (let i = 0; i < runs.length; i++) {
    const byte = runs.charCodeAt(i);
    const end = offset + (byte >> 4) + 1;
    if (end > size) return null;
    dots.fill(byte & 15, offset, end);
    offset = end;
  }
  return offset === size ? { id: packet.id, di: packet.di, pg: packet.pg, dots } : null;
}

function updateMacroDisplay() {
  const canvas = surface.querySelector('.macro-display');
  const open = surface.querySelector('.macro-fullscreen-open');
  if (canvas) paintMacroDisplay(canvas);
  if (open) open.disabled = canvas.hidden;
  if (macroFullscreen.open) {
    paintMacroDisplay(fullscreenCanvas);
    byId('macro-fullscreen-empty').hidden = !fullscreenCanvas.hidden;
  }
}

function paintMacroDisplay(canvas) {
  const frame = model.macroFrame;
  canvas.hidden = !matchesMacroPage(frame);
  if (canvas.hidden) return;
  const trackColor = track()?.color;
  const color = validColor(trackColor) ? trackColor : getComputedStyle(canvas).getPropertyValue('--accent').trim();
  const painted = paintedMacros.get(canvas);
  if (painted?.frame === frame && painted.color === color) return;
  const ctx = canvas.getContext('2d');
  if (!ctx) {
    canvas.hidden = true;
    return;
  }
  const paths = Array.from({ length: 16 }, () => new Path2D());
  for (const [index, level] of frame.dots.entries()) {
    const x = (index % macroWidth + 0.5) * macroPitch;
    const y = (Math.floor(index / macroWidth) + 0.5) * macroPitch;
    const radius = macroPitch * 0.38;
    paths[level].moveTo(x + radius, y);
    paths[level].arc(x, y, radius, 0, 2 * Math.PI);
  }
  ctx.clearRect(0, 0, canvas.width, canvas.height);
  ctx.fillStyle = color;
  for (const [level, path] of paths.entries()) {
    ctx.globalAlpha = level === 0 ? 0.08 : 0.16 + 0.84 * level / 15;
    ctx.fill(path);
  }
  paintedMacros.set(canvas, { frame, color });
}

function updateMacroFullscreenNavigation() {
  const macro = macros();
  const device = macro?.devs?.[macro.di];
  const page = macro?.pgs?.[macro.pg];
  byId('macro-fullscreen-title').textContent = [device, page].filter(Boolean).join(' · ') || 'Device display';
  byId('macro-fullscreen-prev').disabled = !canControl() || !(macro?.pg > 0);
  byId('macro-fullscreen-next').disabled = !canControl() || !(macro?.pg < macro?.pgs?.length - 1);
}

for (const [id, step] of [['macro-fullscreen-prev', -1], ['macro-fullscreen-next', 1]]) {
  byId(id).addEventListener('click', () => {
    if (macroFullscreen.open && model.screen === 'Macros') navigateMacros('page', step);
  });
}
macroFullscreen.addEventListener('close', () => {
  if (!macroFullscreen.open && live() && model.screen === 'Macros' &&
      (document.activeElement === document.body || macroFullscreen.contains(document.activeElement))) {
    surface.querySelector('.macro-fullscreen-open')?.focus({ preventScroll: true });
  }
});

function restoreMacroFollow() {
  try { return localStorage.getItem(macroFollowStorage) !== 'false'; } catch { return true; }
}

function navigateMacros(s, i) {
  const macro = macros();
  if (!macro || model.screen !== 'Macros') return;
  edit({ t: 'nav', s, i, id: macro.id, di: macro.di, pg: macro.pg ?? 0, rev: model.project.rev });
}

function macroSteps(kind, current, count, label) {
  const row = node('div', undefined, 'macro-steps');
  const arrow = step => {
    const control = button(step < 0 ? '‹' : '›', () => {
      if (control.isConnected) navigateMacros(kind, step);
    });
    control.disabled = !canControl() || !macros() || current < 0 || current + step < 0 || current + step >= count;
    control.setAttribute('aria-label', (step < 0 ? 'Previous ' : 'Next ') + kind);
    return control;
  };
  row.append(arrow(-1), label, arrow(1));
  return row;
}

function buildMacros() {
  const heading = node('div', undefined, 'section-bar macro-bar');
  const follow = button('Follow', () => {
    const on = !model.macroFollow;
    if (!send({ t: 'mfollow', on })) return;
    model.macroFollow = on;
    follow.setAttribute('aria-pressed', String(on));
    try { localStorage.setItem(macroFollowStorage, String(on)); } catch { /* Keep in memory. */ }
  });
  follow.setAttribute('aria-label', 'Follow the controller');
  follow.setAttribute('aria-pressed', String(model.macroFollow));
  heading.append(node('h2', 'Macros'), follow);
  const row = node('div', undefined, 'section-bar macro-nav');
  const order = model.project.tracks.filter(item => item.kind !== 'return');
  row.append(macroSteps('track', order.findIndex(item => item.id === model.project.you),
    order.length, node('strong', track()?.name ?? 'No track')));
  surface.append(heading, row);
  const macro = macros();
  if (model.learn || macro?.auto) {
    const status = model.learn ? 'Learn · ' + model.learn + ' · Move a knob to assign it.' : 'Recording automation';
    surface.append(node('p', status, 'empty macro-status'));
  }
  if (!macro || (!macro.k.length && !model.learn)) {
    surface.append(node('p', 'No macro controls on this track.', 'empty'));
    return;
  }
  const display = makeMacroDisplay('macro-display');
  if (typeof macroFullscreen.showModal === 'function') {
    const open = button('Full screen', () => {
      if (!live() || display.hidden || macroFullscreen.open) return;
      try {
        macroFullscreen.showModal();
      } catch {
        notice('The device display could not open full screen.');
        return;
      }
      updateMacroFullscreenNavigation();
      updateMacroDisplay();
    });
    open.className = 'macro-fullscreen-open';
    open.setAttribute('aria-haspopup', 'dialog');
    open.setAttribute('aria-controls', 'macro-fullscreen');
    open.disabled = true;
    heading.append(open);
  }
  const device = document.createElement('select');
  device.setAttribute('aria-label', 'Macro device');
  device.disabled = !canControl();
  for (const [index, name] of (macro.devs ?? []).entries()) device.add(new Option(name, index));
  device.value = macro.di;
  device.addEventListener('change', () => {
    if (device.isConnected) navigateMacros('deviceAt', Number(device.value));
  });
  row.append(macroSteps('device', macro.di, macro.devs?.length ?? 0, device));
  if (macro.pgs?.length) {
    const page = document.createElement('select');
    page.setAttribute('aria-label', 'Macro page');
    page.disabled = !canControl();
    for (const [index, name] of macro.pgs.entries()) page.add(new Option(name, index));
    page.value = macro.pg;
    page.addEventListener('change', () => {
      if (page.isConnected) navigateMacros('pageAt', Number(page.value));
    });
    row.append(page);
  }
  const bank = node('div', undefined, 'macro-bank');
  surface.append(display, bank);
  const knobs = model.learn ? Array.from({ length: 8 }, (_, i) => macro.k[i] ?? {}) : macro.k;
  for (const [i, knob] of knobs.entries()) {
    if (!knob.map && !knob.n && !model.learn) continue;
    const row = node('div', undefined, 'macro-row');
    const [label, range] = makeRange(knob.map ?? knob.n ?? 'Macro ' + (i + 1), 0, 1, {
      t: 'mac', id: macro.id, di: macro.di, pg: macro.pg ?? 0, i,
    });
    range.dataset.macro = i;
    row.append(label, node('output'));
    bank.append(row);
  }
}

function updateSurface(themeChanged = false) {
  if (['XY', 'Macros', 'Pads'].includes(model.screen)) {
    const color = track()?.color;
    if (validColor(color)) {
      surface.style.setProperty('--track-value', color);
      surface.style.setProperty('--track-value-ink', remoteTheme.trackInk(color));
    } else {
      surface.style.removeProperty('--track-value');
      surface.style.removeProperty('--track-value-ink');
    }
  }
  if (model.screen === 'Keys' && midiTrack()) {
    const project = projectKey();
    const label = `${project ? 'Project' : 'Default'} · ${keyName(project ?? { root: 0, minor: false })}`;
    const option = surface.querySelector('select')?.children[0];
    if (option && option.textContent !== label) option.textContent = label;
  } else if (model.screen === 'Mixer' && model.mix) {
    const master = byId('master-volume');
    if (master) {
      const [value, left, right, owner, connection] = model.mix.m;
      syncReadout(master.closest('.mix-row'), left, right, owner, connection);
      syncFader(master, value, connection);
    }
    for (const row of surface.querySelectorAll('[data-mix]')) {
      const found = model.mix.ch.find(record => record[0] === Number(row.dataset.mix));
      if (!found) continue;
      syncReadout(row, found[6], found[7], found[8], found[9]);
      for (const [index, kind] of ['vol', 'pan', 'mute', 'solo', 'arm'].entries()) {
        const control = row.querySelector(`[data-kind="${kind}"]`);
        if (index < 2) syncFader(control, found[index + 1], found[index === 0 ? 9 : 10]);
        else control?.setAttribute('aria-pressed', String(Boolean(found[index + 1])));
      }
    }
  } else if (model.screen === 'Scenes' && model.scene) {
    for (const launch of surface.querySelectorAll('[data-scene]')) {
      const index = Number(launch.dataset.scene);
      const queued = sceneQueued(index);
      launch.setAttribute('aria-pressed', String(Boolean(queued)));
      launch.setAttribute('aria-current', String(model.scene.sel?.row === index));
      launch.title = queued ? 'Hold to cancel' : '';
    }
    const rows = sceneRows(), tracks = sceneTracks();
    for (const slot of sceneSlots.values()) {
      if (slot.classList.contains('scene-group-slot')) updateGroupSlot(slot, rows, tracks);
      else updateSceneSlot(slot, rows, tracks, themeChanged);
    }
  } else if (model.screen === 'XY') {
    updateXy();
  } else if (model.screen === 'Macros') {
    updateMacroDisplay();
    if (macroFullscreen.open) updateMacroFullscreenNavigation();
    const macro = macros();
    for (const control of surface.querySelectorAll('[data-macro]')) {
      const i = Number(control.dataset.macro);
      const knob = macro.k[i] ?? {};
      syncRange(control, knob.map ? model.mappedPositions[i] ?? .5 : knob.v);
      drawDial(control);
      const text = knob.map ? Math.round(Number(control.value) * 100) + '%' : knob.txt;
      if (text) control.setAttribute('aria-valuetext', text);
      else control.removeAttribute('aria-valuetext');
      control.closest('.macro-row').querySelector('output').textContent = text ?? '';
      const automated = knob.a === true && !knob.map;
      control.closest('.macro-row').toggleAttribute('data-automated', automated);
      if (automated) control.setAttribute('aria-description', 'Automated');
      else control.removeAttribute('aria-description');
    }
  }
}

byId('pair-form').addEventListener('submit', event => {
  event.preventDefault();
  const field = byId('code');
  const code = field.value.trim();
  field.value = '';
  if (/^[0-9]{4}$/.test(code)) {
    pairWith(code);
    forgetProject();
    connect();
  }
});
byId('code').addEventListener('input', ({ target }) => {
  const digits = target.value.replace(/\D/g, '').slice(0, 4);
  if (target.value !== digits) target.value = digits;
  if (digits.length === 4) byId('pair-form').requestSubmit();
});
byId('rejoin').addEventListener('click', connect);
byId('leave').addEventListener('click', () => {
  stopAwaitingHost();
  clearPresses(true);
  finishGestures(true);
  finishCc(true);
  send({ t: 'bye' });
  if (!model.kept) forgetPairing();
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
byId('previous-track').addEventListener('click', () => stepTrack(-1));
byId('next-track').addEventListener('click', () => stepTrack(1));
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
    keepPhone({ screen: tab.dataset.screen });
    openTransport(false);
    selectScreen(tab.dataset.screen);
  });
}
for (const control of document.querySelectorAll('[data-transport]')) {
  const t = control.dataset.transport;
  control.addEventListener('click', () => {
    if (t === 'rec') record();
    else if (['loop', 'met'].includes(t)) edit({ t, on: !model.transport?.[t] });
    else edit({ t: t === 'play' && model.transport?.play ? 'stop' : t });
  });
}
byId('tempo').addEventListener('click', () => openTransport(byId('transport-tools').hidden));
byId('count-in').addEventListener('click', stopCountIn);
byId('about-link').addEventListener('click', () => toast(weak() ?
  `Latency is ${model.rtt} ms. Move closer to the router or put the phone on 5 GHz Wi-Fi.` :
  `Connected to ${model.host || 'NDMS'} over ${model.via}${model.rtt < 0 ? '' : ` · ${model.rtt} ms`}`));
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
    releaseKeyPointer(event);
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
  if (!tiltActive()) finishXy(true);
  if (model.screen === 'Pads') clearPresses(true);
  finishCc(true);
});
window.addEventListener('resize', () => {
  if (model.screen === 'Keys' || model.screen === 'Pads') refresh();
});
window.addEventListener('keyup', event => noteOff(`k${event.code}`));
window.addEventListener('blur', () => {
  clearPresses(true);
  finishGestures(true, true);
  finishCc(true);
});
// Plain HTTP on a LAN cannot request a screen lock. Start silent playback inside the touch.
async function keepAwake() {
  if (!live() || document.hidden || (awake && !awake.video?.paused)) return;
  const request = {};
  awake = request;
  if (window.isSecureContext && navigator.wakeLock) {
    try {
      const lock = await navigator.wakeLock.request('screen');
      if (awake !== request) return lock.release().catch(() => {});
      request.lock = lock;
      lock.addEventListener('release', () => {
        if (awake === request) awake = undefined;
      }, { once: true });
      return;
    } catch {
      if (awake !== request) return;
    }
  }
  request.video = byId('keep-awake');
  request.video.muted = true;
  try { await request.video.play(); } catch {
    if (awake === request) awake = undefined;
  }
}

function releaseScreen() {
  const current = awake;
  awake = undefined;
  current?.lock?.release().catch(() => {});
  current?.video?.pause();
}

window.addEventListener('pointerdown', keepAwake, true);
window.addEventListener('pagehide', () => {
  releaseScreen();
  clearPresses(true);
  finishGestures(true);
  finishCc(true);
});
document.addEventListener('visibilitychange', () => {
  if (document.hidden) {
    releaseScreen();
    clearPresses(true);
    finishGestures(true);
    finishCc(true);
  } else if (model.link === 'lost' && model.token) {
    connect();
  } else if (connected()) {
    ping();
  }
});

byId('player-name').addEventListener('change', event => {
  const input = event.currentTarget;
  input.value = input.value.trim() || guessName();
  keepPhone({ name: input.value });
  send({ t: 'name', s: input.value });
});
for (const [id, choice] of [['haptics', 'haptics'], ['count-in-choice', 'countIn']]) {
  const input = byId(id);
  input.checked = phone[choice];
  input.addEventListener('change', () => keepPhone({ [choice]: input.checked }));
}

// Safari on iPhone has no page full screen. A page opened from the Home Screen already has it.
const filled = () => document.fullscreenElement ?? document.webkitFullscreenElement ?? null;
async function toggleFullscreen() {
  const root = document.documentElement;
  try {
    if (filled()) {
      await (document.exitFullscreen ?? document.webkitExitFullscreen).call(document);
      return;
    }
    if (document.fullscreenEnabled || document.webkitFullscreenEnabled) {
      await (root.requestFullscreen ?? root.webkitRequestFullscreen).call(root, { navigationUI: 'hide' });
      return;
    }
  } catch { /* Refused, as without the API. */ }
  toast('This browser can’t hide its bars. Share → Add to Home Screen opens NDMS Remote full-screen.');
}
const fill = byId('fullscreen');
fill.hidden = navigator.standalone === true || matchMedia('(display-mode: standalone)').matches === true;
fill.addEventListener('click', toggleFullscreen);
for (const type of ['fullscreenchange', 'webkitfullscreenchange']) {
  document.addEventListener(type, () => {
    fill.setAttribute('aria-pressed', String(Boolean(filled())));
    fill.setAttribute('aria-label', filled() ? 'Exit full-screen page' : 'Full-screen page');
  });
}

const showTheme = () => { byId('theme-caption').textContent = remoteTheme.wearing(); };
remoteTheme.bind(byId('theme-mode'), () => {
  showTheme();
  updateSurface(true);
});
showTheme();
bindSessionGrid(byId('session-grid'));

const fragment = new URLSearchParams(location.hash.slice(1));
const code = fragment.get('p');
loadPairing();
if (code !== null) {
  history.replaceState(null, '', location.pathname + location.search);
  pairWith(/^[0-9]{4}$/.test(code) ? code : '');
}
connect();
if (navigator.serviceWorker && window.isSecureContext) {
  navigator.serviceWorker.register('/sw.js').catch(() => {});
}
