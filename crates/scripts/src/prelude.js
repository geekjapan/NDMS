// SPDX-License-Identifier: AGPL-3.0-only
// Tool declaration and helper conventions adapted from Nota DAW Team and contributors (2026).
((stage, logLine, declare, rejectListener, tracks, transport) => {
  const operations = [
    'rename_track', 'set_track_volume', 'set_track_pan',
    'set_track_mute', 'set_track_solo', 'set_tempo',
  ];
  const nota = Object.create(null);
  for (const operation of operations) {
    nota[operation] = args => stage(operation, args);
  }
  for (const track of tracks) Object.freeze(track);
  Object.freeze(transport);
  const overview = Object.freeze({ bpm: transport.bpm, tracks: Object.freeze(tracks) });
  nota.get_overview = () => overview;
  nota.get_transport = () => transport;
  nota.list = () => [
    { name: 'get_overview', safety: 'read' },
    { name: 'get_transport', safety: 'read' },
    ...operations.map(name => ({ name, safety: 'change' })),
  ];
  Object.defineProperty(globalThis, 'nota', { value: Object.freeze(nota) });
  let declaration;
  globalThis.tool = item => {
    if (declaration || !item || typeof item.run !== 'function') {
      throw new TypeError('expected one tool({ run(args) { … } }) declaration');
    }
    declare(item.can ?? 'change');
    declaration = item;
    return item;
  };
  globalThis.on = rejectListener;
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
  return given => {
    if (!declaration) return null;
    const args = Object.create(null);
    for (const [key, param] of Object.entries(declaration.params ?? {})) {
      if (param?.default !== undefined) args[key] = param.default;
    }
    return declaration.run(Object.assign(args, given));
  };
})
