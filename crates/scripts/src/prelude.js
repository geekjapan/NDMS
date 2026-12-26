// SPDX-License-Identifier: AGPL-3.0-only
// Tool declaration and helper conventions adapted from Nota DAW Team and contributors (2026).
(({stage, getSend, getClips, getClipData}, logLine, declare, register, tracks, transport, operations) => {
  const nota = Object.create(null);
  const create = Object.create;
  const assign = Object.assign;
  const PromiseType = Promise;
  const [edits, reads] = operations;
  for (const [operation] of edits) {
    nota[operation] = args => stage(operation, args);
  }
  const returns = [];
  const overviewTracks = tracks.map(({ sends, returnIndex, ...track }) => {
    if (track.type === 'return') {
      returns.push(Object.freeze({ id: track.id, name: track.name, bus: returnIndex ?? returns.length }));
    }
    Object.defineProperty(track, 'clips', { enumerable: true, get: () => getClips(track.id) });
    return Object.freeze(track);
  });
  Object.freeze(transport);
  const overview = Object.freeze({ bpm: transport.bpm, tracks: Object.freeze(overviewTracks) });
  Object.freeze(returns);
  nota.get_overview = () => overview;
  nota.get_transport = () => transport;
  nota.list_returns = () => returns;
  nota.get_send = getSend;
  nota.get_clip_notes = args => getClipData(args, false);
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
  const push = Function.call.bind(Array.prototype.push);
  globalThis.on = (event, handler, options = {}) => {
    if (typeof handler !== 'function') throw new TypeError('listener requires a handler');
    register(event, options);
    push(listeners, handler);
  };
  const stringify = JSON.stringify;
  const write = (...args) => logLine(args.map(arg => typeof arg === 'string' ? arg : stringify(arg) ?? String(arg)).join(' '));
  Object.assign(globalThis, {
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
