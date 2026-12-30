// SPDX-License-Identifier: AGPL-3.0-only
// Tool declaration and helper conventions adapted from Nota DAW Team and contributors (2026).
(({stage, callUserTool, useUserToolCatalog, definition, reference, getTracks, getTransport, getSend, getOverviewTracks, getClipData, getSession, getSessionNotes, getDeviceList, getDeviceParameters, getTwinPattern, getRhythm, getProjectKey, getTrackFlag, getTrackInput, getSections, getAutomation, listRackChainMidiFx, getRackLayout, readInsertMacros, getInstrumentMacros, getSidechain, getSampleInfo, getPresetState, historyShared}, logLine, declare, register, operations, inspectOnly) => {
  const nota = Object.create(null);
  const create = Object.create;
  const assign = Object.assign;
  const PromiseType = Promise;
  const [edits, reads, destructive, userTools] = operations;
  // Preserve explicit nulls without silently treating NaN or infinity as omitted fields.
  const finite = Number.isFinite, InvalidNumber = TypeError, stringify = JSON.stringify;
  const checkNumber = (_, value) => {
    if (typeof value === 'number' && !finite(value)) throw new InvalidNumber('Expected a finite number');
    return value;
  };
  // A staged owner request has no value yet. Stop before dependent JS runs.
  const awaitingHost = create(null);
  for (const [operation, fields] of [...edits, ...destructive]) {
    nota[operation] = args => stage(operation, fields.length === 0 || operation === 'back_to_arrangement' || operation === 'save_version' ? args ?? {} : args, checkNumber, awaitingHost);
  }
  for (const [name] of userTools) {
    nota[name] = args => callUserTool(name, args ?? {}, checkNumber);
  }
  const freeze = Object.freeze;
  const define = Object.defineProperty;
  const push = Function.call.bind(Array.prototype.push);
  const parse = JSON.parse, InvalidRange = RangeError;
  const readOverviewList = saved => {
    if (saved[1] !== null) throw new InvalidRange(saved[1]);
    return parse(saved[0]);
  };
  nota.get_overview = () => {
    const tracks = getOverviewTracks();
    for (let i = 0; i < tracks.length; i++) {
      const track = tracks[i];
      // Keep the captured bytes on the bounded JS heap and parse only the lists a script reads.
      const { devices, midiFx, clips } = track;
      define(track, 'devices', { enumerable: true, get: () => readOverviewList(devices) });
      define(track, 'midiFx', { enumerable: true, get: () => readOverviewList(midiFx) });
      define(track, 'clips', { enumerable: true, get: () => readOverviewList(clips) });
      freeze(track);
    }
    return freeze({ ...getTransport(true), tracks: freeze(tracks) });
  };
  nota.get_transport = () => freeze(getTransport(false));
  nota.get_project_key = () => getProjectKey();
  nota.list_sections = () => getSections();
  if (historyShared) {
    nota.list_versions = () => reference('list_versions', {});
  }
  nota.list_midi_output_roles = () => reference('list_midi_output_roles', {});
  nota.get_external_midi = args => reference('get_external_midi', args);
  nota.get_midi_routes = args => reference('get_midi_routes', args ?? {});
  nota.get_group_link = args => getTrackFlag(args, true);
  nota.get_piano_fold = args => getTrackFlag(args, false);
  nota.get_track_input = args => getTrackInput('get_track_input', args);
  nota.get_input_channels = args => getTrackInput('get_input_channels', args);
  nota.get_track_midi_input = args => getTrackInput('get_track_midi_input', args);
  nota.get_track_monitor = args => getTrackInput('get_track_monitor', args);
  nota.get_record_input = args => getTrackInput('get_record_input', args);
  nota.get_device_sidechain = args => getSidechain('get_device_sidechain', args);
  nota.get_instrument_sidechain = args => getSidechain('get_instrument_sidechain', args);
  nota.list_sidechain_sources = args => getSidechain('list_sidechain_sources', args ?? {});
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
  for (const name of ['list_themes', 'get_theme', 'list_user_tools', 'read_user_tool', 'read_custom_device', 'get_plugin_state', 'get_track_meter', 'get_master_meter', 'get_engine_info', 'get_cpu_load', 'list_audio_inputs', 'list_midi_outputs',
    'list_system_fonts', 'list_user_presets', 'list_ai_models', 'list_plugins', 'find_plugin', 'list_downloads',
    'list_midi_devices', 'list_controllers', 'list_controller_profiles', 'get_midi_mappings', 'get_midi_activity', 'get_controller_focus']) {
    if (reads.some(([operation]) => operation === name)) {
      nota[name] = args => reference(name, args ?? {});
    }
  }
  if (reads.some(([name]) => name === 'controller_sent')) {
    nota.controller_sent = args => stage('controller_sent', args, checkNumber, awaitingHost);
  }
  if (reads.some(([name]) => name === 'preview_theme')) {
    nota.preview_theme = args => stage('preview_theme', args, checkNumber);
  }
  nota.get_theme_catalogue = args => reference('get_theme_catalogue', args ?? {});
  nota.validate_theme = args => reference('validate_theme', args ?? {});
  nota.list_dsp_library = args => reference('list_dsp_library', args ?? {});
  nota.check_dsp = args => reference('check_dsp', args ?? {});
  nota.list_patch_blocks = args => reference('list_patch_blocks', args ?? {});
  nota.list_skills = args => reference('list_skills', args ?? {});
  nota.get_skill = args => reference('get_skill', args ?? {});
  nota.search_skills = args => reference('search_skills', args ?? {});
  nota.list_device_kinds = args => reference('list_device_kinds', args ?? {});
  nota.list_midi_fx_kinds = args => reference('list_midi_fx_kinds', args ?? {});
  nota.list_devices = args => getDeviceList(args, false);
  nota.describe_device = args => getDeviceParameters('describe_device', args);
  nota.get_device_state = args => getDeviceParameters('get_device_state', args);
  nota.get_twin_pattern = getTwinPattern;
  nota.get_sampler_info = args => getSampleInfo('get_sampler_info', args);
  nota.get_grain_info = args => getSampleInfo('get_grain_info', args);
  for (const name of ['search_samples', 'get_sample_info', 'find_similar_samples']) {
    if (reads.some(([operation]) => operation === name)) {
      nota[name] = args => reference(name, args ?? {});
    }
  }
  nota.get_rhythm = args => getRhythm('get_rhythm', args);
  nota.get_rhythm_macros = args => getRhythm('get_rhythm_macros', args);
  nota.get_rhythm_voice_fx = args => getRhythm('get_rhythm_voice_fx', args);
  nota.list_midi_fx = args => getDeviceList(args, true);
  nota.list_rack_chain_midi_fx = listRackChainMidiFx;
  nota.get_rack = args => getRackLayout('get_rack', args);
  nota.get_effect_rack = args => getRackLayout('get_effect_rack', args);
  nota.get_midi_rack = args => getRackLayout('get_midi_rack', args);
  nota.get_effect_rack_macros = args => readInsertMacros('get_effect_rack_macros', args);
  nota.list_effect_rack_mappings = args => readInsertMacros('list_effect_rack_mappings', args);
  nota.get_midi_rack_macros = args => readInsertMacros('get_midi_rack_macros', args);
  nota.list_midi_rack_mappings = args => readInsertMacros('list_midi_rack_mappings', args);
  nota.get_macros = args => getInstrumentMacros(args, false);
  nota.list_macro_mappings = args => getInstrumentMacros(args, true);
  nota.list_instrument_kinds = args => reference('list_instrument_kinds', args ?? {});
  nota.list_factory_presets = args => reference('list_factory_presets', args ?? {});
  nota.list_mosaic_presets = args => reference('list_mosaic_presets', args ?? {});
  nota.read_preset_state = getPresetState;
  nota.list_drum_kits = args => reference('list_drum_kits', args ?? {});
  nota.get_send = getSend;
  nota.list_automation = args => getAutomation(args, false);
  nota.get_automation_points = args => getAutomation(args, true);
  nota.get_clip_notes = args => getClipData(args, false);
  nota.get_session = () => getSession();
  if (reads.some(([name]) => name === 'get_session_selection')) {
    nota.get_session_selection = () => reference('get_session_selection', {});
  }
  nota.get_session_notes = getSessionNotes;
  nota.get_clip_controllers = args => getClipData(args, true);
  nota.list = () => {
    useUserToolCatalog?.();
    const catalog = [];
    for (const [items, safety] of [[edits, 'change'], [destructive, 'destroy'], [reads, 'read']]) {
      for (const [name] of items) push(catalog, { name, description: definition(name).description, safety });
    }
    for (const [name, description, safety] of userTools) push(catalog, { name, description, safety });
    return catalog;
  };
  nota.describe = name => definition(String(name)).inputSchema;
  // NotaError identifies the operation even when a tool catches the failure.
  const keys = Object.keys, isArray = Array.isArray, ErrorType = Error, textOf = String;
  const noFields = new Set(reads.filter(([, fields]) => fields.length === 0).map(([op]) => op));
  for (const [name, invoke] of Object.entries(nota)) {
    const noArgs = noFields.has(name);
    define(nota, name, {value(arg) {
      const tool = name === 'describe' ? textOf(arg) : name;
      try {
        if (noArgs && arg != null && (typeof arg !== 'object' || isArray(arg) || keys(arg).length)) {
          throw new ErrorType('Expected an empty object');
        }
        return invoke(name === 'describe' ? tool : arg);
      } catch (error) {
        if (error instanceof ErrorType) {
          define(error, 'name', {value: 'NotaError'});
          define(error, 'tool', {value: tool});
        }
        throw error;
      }
    }});
  }
  Object.defineProperty(globalThis, 'nota', { value: freeze(inspectOnly ? create(null) : nota) });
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
  const join = args => args.map(arg => typeof arg === 'string' ? arg : stringify(arg) ?? String(arg)).join(' ');
  const write = (...args) => logLine(join(args), false);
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
    seed: value => { nextRandom = seededRandom(value); },
    jitter: amplitude => (nextRandom() * 2 - 1) * +amplitude,
    log: write,
    warn: (...args) => logLine(join(args), true),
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
    try {
      return call(declaration.run, declaration.item, assign(args, given));
    } catch (error) {
      if (error === awaitingHost) return null;
      throw error;
    }
  };
})
