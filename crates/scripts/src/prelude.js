// SPDX-License-Identifier: AGPL-3.0-only
// Tool declaration and helper conventions adapted from Nota DAW Team and contributors (2026).
(({stage, getTracks, getTransport, getSend, getClips, getClipData, getSessionNotes}, logLine, declare, register, operations) => {
  const nota = Object.create(null);
  const create = Object.create;
  const assign = Object.assign;
  const PromiseType = Promise;
  const [edits, reads] = operations;
  for (const [operation, fields] of edits) {
    nota[operation] = args => stage(operation, fields.length === 0 ? args ?? {} : args);
  }
  const freeze = Object.freeze;
  const define = Object.defineProperty;
  const push = Function.call.bind(Array.prototype.push);
  nota.get_overview = () => {
    const tracks = getTracks();
    const overviewTracks = [];
    for (let i = 0; i < tracks.length; i++) {
      const { sends, returnIndex, muteBeforeSolo, ...track } = tracks[i];
      define(track, 'clips', { enumerable: true, get: () => getClips(track.id) });
      push(overviewTracks, freeze(track));
    }
    return freeze({ bpm: getTransport().bpm, tracks: freeze(overviewTracks) });
  };
  nota.get_transport = () => freeze(getTransport());
  nota.list_returns = () => {
    const returns = [];
    const tracks = getTracks();
    for (let i = 0; i < tracks.length; i++) {
      const track = tracks[i];
      if (track.type === 'return') {
        push(returns, freeze({ id: track.id, name: track.name, bus: track.returnIndex ?? returns.length }));
      }
    }
    return freeze(returns);
  };
  nota.get_send = getSend;
  nota.get_clip_notes = args => getClipData(args, false);
  nota.get_session_notes = getSessionNotes;
  nota.get_clip_controllers = args => getClipData(args, true);
  nota.list = () => [
    ...edits.map(([name]) => ({ name, safety: 'change' })),
    ...reads.map(([name]) => ({ name, safety: 'read' })),
  ];
  Object.defineProperty(globalThis, 'nota', { value: Object.freeze(nota) });
  let declaration;
  globalThis.tool = item => {
    if (declaration || !item || typeof item.run !== 'function') {
      throw new TypeError('expected one tool({ run(args) { … } }) declaration');
    }
    const { name = '', description = '', can = 'change', params = {}, run } = item;
    declare({ name, description, can, params });
    declaration = { item, run };
    return item;
  };
  const listeners = [];
  globalThis.on = (event, handler, options = {}) => {
    if (typeof handler !== 'function') throw new TypeError('listener requires a handler');
    register(event, options);
    push(listeners, handler);
  };
  const stringify = JSON.stringify;
  const write = (...args) => logLine(args.map(arg => typeof arg === 'string' ? arg : stringify(arg) ?? String(arg)).join(' '));
  const { abs, max, min, random, trunc } = Math;
  const SampleBuffer = Int32Array;
  let nextRandom = random;
  const randomMax = 2147483647;
  const randomSlots = 55;
  function seededRandom(value) {
    // Match the subtractive stream of .NET's seeded System.Random, including Int32 overflow.
    const magnitude = abs(max(-randomMax, min(randomMax, trunc(+value) || 0)));
    const samples = new SampleBuffer(randomSlots);
    let previous = 161803398 - magnitude;
    let next = 1;
    let slot = randomSlots - 1;
    samples[slot] = previous;
    for (let i = 1; i < randomSlots; i++) {
      slot = (slot + 21) % randomSlots;
      samples[slot] = next;
      const difference = (previous - next) | 0;
      previous = next;
      next = difference < 0 ? difference + randomMax : difference;
    }
    for (let pass = 0; pass < 4; pass++) {
      for (let i = 0; i < randomSlots; i++) {
        const difference = (samples[i] - samples[(i + 31) % randomSlots]) | 0;
        samples[i] = difference < 0 ? difference + randomMax : difference;
      }
    }
    let index = 0;
    return () => {
      let sample = (samples[index] - samples[(index + 21) % randomSlots]) | 0;
      if (sample === randomMax) sample--;
      if (sample < 0) sample += randomMax;
      samples[index] = sample;
      index = (index + 1) % randomSlots;
      return sample * (1 / randomMax);
    };
  }
  Object.assign(globalThis, {
    seed(value) { nextRandom = seededRandom(value); },
    jitter: amplitude => (nextRandom() * 2 - 1) * +amplitude,
    log: write,
    warn: write,
    clamp: (value, min, max) => Math.min(Math.max(value, min), Math.max(min, max)),
  });
  const parameter = (fields) => Object.defineProperty(fields, 'describe', {
    value(description) { this.description = String(description); return this; },
  });
  Object.assign(globalThis, {
    number: (min, max, value = min, unit) => parameter({ type: 'number', min, max, default: value, unit }),
    int: (min, max, value = min) => parameter({ type: 'int', min, max, default: value }),
    percent: (value = 0) => parameter({ type: 'number', min: 0, max: 100, default: value, unit: '%' }),
    ms: (min, max, value = min) => parameter({ type: 'number', min, max, default: value, unit: 'ms' }),
    yesNo: (value = false) => parameter({ type: 'bool', default: Boolean(value) }),
    text: (value = '') => parameter({ type: 'text', default: String(value) }),
    choice: (options, value = options[0]) => parameter({ type: 'choice', options, default: value }),
    track: () => parameter({ type: 'track' }),
    clip: () => parameter({ type: 'clip' }),
    device: () => parameter({ type: 'device' }),
  });
  const call = Function.call.bind(Function.prototype.call);
  return (given, handlers) => {
    if (handlers) {
      for (let i = 0; i < handlers.length; i++) {
        if (call(listeners[handlers[i]], undefined, given) instanceof PromiseType) {
          throw new TypeError('async listeners are unsupported');
        }
      }
      return null;
    }
    if (!declaration) return null;
    const args = create(null);
    return call(declaration.run, declaration.item, assign(args, given));
  };
})
