// Run with node --test web/client.test.cjs. No server or npm dependencies.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const { join } = require('node:path');

function loadCore(html = fs.readFileSync(join(__dirname, 'index.html'), 'utf8')) {
  const script = html.match(/<script>([\s\S]*?)<\/script>/)[1];
  const ctx = vm.createContext({ AbortSignal, setTimeout, clearTimeout });
  // Do not mount the DOM in the test runner. Parse the entire inline script.
  vm.runInContext(script, ctx);
  return vm.runInContext('({ probeExample, examples, createDebugger, breakpointMap, compileInput, compileConfig, bitViews, localValue, describeFunction, memoryByte, liveInputs, editValue, describeSystem, describeChildResult, describeContextEvent })', ctx);
}
const plain = value => JSON.parse(JSON.stringify(value));

test('compile config validates exact resource limits and timer values', () => {
  const { compileConfig } = loadCore();
  const defaults = { features: 14, operandBytes: 1048576, controlBytes: 24576, memoryPages: 1024, timer: 64 };
  assert.deepEqual(plain(compileConfig(defaults)), defaults);
  assert.deepEqual(plain(compileConfig({ ...defaults, features: 0, memoryPages: 0, timer: 0 })), { ...defaults, features: 0, memoryPages: 0, timer: 0 });
  for (const [key, value] of [['features', 1], ['features', 16], ['operandBytes', 7], ['controlBytes', 8388616], ['memoryPages', 1025], ['timer', 1000001], ['timer', 1.5], ['timer', NaN]]) {
    assert.throws(() => compileConfig({ ...defaults, [key]: value }), undefined, key + ' invalid');
  }
});

test('machine controls serialize revisions, guard IRQ edits and retain back at terminal state', async () => {
  const { model, requests } = harness(loadCore().createDebugger);
  const compile = model.compile(input);
  const ready = { ...state('step'), revision: '1', machine: { active: 'worker', back: true } };
  requests[0].resolve({ id: 'machine', state: ready });
  await compile;
  assert.equal(typeof model.control, 'function', 'machine control API');
  const inject = model.control('inject', { value: 2 });
  assert.deepEqual(plain(requests[1].payload), { action: 'control', id: 'machine', revision: '1', command: 'inject', value: 2 });
  await model.control('timer', { value: 64 });
  assert.equal(requests.length, 2, 'controls do not overlap');
  requests[1].resolve({ ...ready, revision: '2', machine: { active: 'irq', back: true } });
  await inject;
  await model.edit({ target: 'stack', index: 0, offset: 0 }, '7');
  await model.control('page', { index: 0, offset: 0, value: 0 });
  await model.control('fault', { value: 1 });
  assert.equal(requests.length, 2, 'no data mutation in handler');
  const timer = model.control('timer', { value: 0 });
  requests[2].resolve({ ...ready, revision: '3', stop: 'fault', edited: true });
  await timer;
  await model.control('inject', { value: 1 });
  assert.equal(requests.length, 3, 'terminal cannot inject');
  const back = model.control('back');
  assert.deepEqual(plain(requests[3].payload), { action: 'control', id: 'machine', revision: '3', command: 'back' });
  requests[3].resolve(ready);
  await back;
  assert.equal(model.view.state.stop, 'step');
  assert.equal(model.view.verification, null);
});

test('uncertain control responses clear the session; rejected controls preserve it', async () => {
  for (const mode of ['rejected', 'lost', 'stale']) {
    const { model, requests } = harness(loadCore().createDebugger);
    const compile = model.compile(input);
    requests[0].resolve({ id: 'm', state: { ...state('step'), revision: '1', machine: { active: 'worker' } } });
    await compile;
    const control = model.control('inject', { value: 0 });
    requests[1].reject(Object.assign(new Error(mode), { rejected: mode !== 'lost', stale: mode === 'stale' }));
    await control;
    assert.equal(!!model.view.state, mode === 'rejected');
  }
});

test('the indirect-call example matches the CPU and oracle fixture', () => {
  const sample = loadCore().examples.watIndirect;
  assert.equal(sample?.source, fs.readFileSync(join(__dirname, '../examples/indirect.wat'), 'utf8'));
  assert.equal(sample.args, '6, 0');
});
const nextTurn = () => new Promise(resolve => setImmediate(resolve));
const state = stop => ({ pc: 4, stop });
const session = (id = 'test') => ({ id, state: state('ready') });
const input = { language: 'rust', source: 'example', optimized: false, entry: 'run', args: ['3'] };

function harness(createDebugger) {
  const requests = [];
  const changes = [];
  const scheduled = [];
  const model = createDebugger(
    payload => new Promise((resolve, reject) => requests.push({ payload, resolve, reject })),
    model => changes.push({ ...model }),
    fn => scheduled.push(fn)
  );
  return { model, requests, changes, scheduled };
}

test('edits are exact, little-endian and never silently narrowed', () => {
  const { editValue } = loadCore();
  assert.equal(editValue('slot', '-1'), '0xffffffffffffffff');
  assert.equal(editValue('slot', '18446744073709551615'), '0xffffffffffffffff');
  assert.equal(editValue('bytes', '0a ff 12'), '0aff12');
  assert.equal(editValue('i32', '0x12345678'), '78563412');
  assert.equal(editValue('i16', '-2'), 'feff');
  assert.equal(editValue('f32', '1'), '0000803f');
  assert.equal(editValue('f64', '-0'), '0000000000000080');
  for (const [type, val] of [['i8','256'], ['i32','-2147483649'], ['bytes','a b'], ['bytes','00'.repeat(257)], ['slot',''], ['slot','0x10000000000000000'], ['f32','1e400'], ['slot','1.2']]) {
    assert.throws(() => editValue(type, val));
  }
});

test('paused edits preserve breakpoints, verify only after reset, and guard stale responses', async () => {
  const { model, requests } = harness(loadCore().createDebugger);
  const compiled = model.compile(input);
  const paused = { ...state('breakpoint'), revision: '12', steps: 9 };
  requests[0].resolve({ id: 'lab', state: paused });
  await compiled;
  model.toggleBreakpoint(4);
  const patch = model.edit({ target: 'stack', index: 271, offset: 0 }, '18446744073709551615');
  assert.deepEqual(plain(requests[1].payload), { action: 'edit', id: 'lab', revision: '12', target: 'stack', index: 271, offset: 0, value: '18446744073709551615' });
  await model.step('isa');
  assert.equal(requests.length, 2);
  requests[1].resolve({ ...paused, revision: '13', edited: true });
  await patch;
  assert.equal(model.view.state.steps, 9);
  assert.ok(model.view.breakpoints.has(4));
  await model.verify();
  assert.equal(requests.length, 2);
  const inspect = model.inspect({ target: 'memory', index: 3, offset: 1024 });
  assert.equal(requests[2].payload.revision, '13');
  model.invalidate();
  requests[2].resolve({ values: ['AA'] });
  await inspect;
  assert.equal(model.view.page, null);
});

test('a stale cursor discards the snapshot before any further actions', async () => {
  for (const action of ['inspect', 'edit', 'step', 'verify']) {
    const { model, requests } = harness(loadCore().createDebugger);
    const compiled = model.compile(input);
    requests[0].resolve({ id: 'lab', state: { ...state('step'), revision: '21' } });
    await compiled;
    const op = model[action](action === 'step' ? 'isa' : { target: 'stack', index: 0, offset: 0 }, '5');
    assert.equal(requests[1].payload.revision, '21');
    requests[1].reject(Object.assign(new Error('stale'), { rejected: true, stale: true }));
    await op;
    assert.equal(model.view.program, null);
    assert.equal(model.view.state, null);
    await model.step('isa');
    assert.equal(requests.length, 2);
  }
});

test('a run spanning multiple budgets refreshes the selected page at pause', async () => {
  const { model, requests, scheduled } = harness(loadCore().createDebugger);
  const compiled = model.compile(input);
  requests[0].resolve({ id: 'lab', state: { ...state('ready'), revision: '1' } });
  await compiled;
  const selection = { target: 'memory', index: 1, offset: 512 };
  const inspect = model.inspect(selection);
  requests[1].resolve({ values: ['AA'] });
  await inspect;
  model.run();
  requests[2].resolve({ ...state('budget'), revision: '2' });
  await nextTurn();
  scheduled.shift()();
  requests[3].resolve({ ...state('breakpoint'), revision: '3' });
  await nextTurn();
  assert.deepEqual(plain(requests[4]?.payload ?? {}), { action: 'inspect', id: 'lab', revision: '3', ...selection });
  requests[4].resolve({ values: ['BB'] });
  await nextTurn();
  assert.deepEqual(plain(model.view.page), { ...selection, values: ['BB'] });
});

test('dispatch does not carry paused data windows between parent and child', async () => {
  const { model, requests } = harness(loadCore().createDebugger);
  const compile = model.compile({ ...input, system: 'dispatch', args: ['$launch'] });
  const snapshot = (active, revision) => ({ ...state('step'), revision, machine: { back: true }, system: { profile: 'dispatch', active } });
  requests[0].resolve({ id: 'lab', state: snapshot('parent', '1') });
  await compile;
  const selection = { target: 'memory', index: 0, offset: 512 };
  for (const [mode, active, revision] of [['isa', 'child', '2'], ['back', 'parent', '1']]) {
    const inspect = model.inspect(selection);
    requests.at(-1).resolve({ values: ['AA'] });
    await inspect;
    const count = requests.length;
    const move = mode === 'back' ? model.control(mode) : model.step(mode);
    requests.at(-1).resolve(snapshot(active, revision));
    await nextTurn();
    assert.equal(requests.length, count + 1, 'do not reopen a different instance’s memory at the old selection');
    await move;
    assert.equal(model.view.page, null);
    assert.equal(model.view.state.system.active, active);
  }
});

test('rejected writes leave paused state intact; lost edit replies invalidate it', async () => {
  const { model, requests } = harness(loadCore().createDebugger);
  const compiled = model.compile(input);
  requests[0].resolve({ id: 'lab', state: { ...state('step'), revision: 'a' } });
  await compiled;
  for (const rejected of [true, false]) {
    const edit = model.edit({ target: 'memory', index: 0, offset: 256 }, '00');
    requests.at(-1).reject(Object.assign(new Error('failed'), { rejected }));
    await edit;
    assert.equal(!!model.view.state, rejected);
  }
});

test('compile sends contract fields and accepts only the current draft', async () => {
  const { model, requests } = harness(loadCore().createDebugger);
  const first = model.compile(input);
  assert.deepEqual(plain(requests[0].payload), { action: 'compile', ...input });
  model.invalidate();
  await model.compile(input);
  assert.equal(requests.length, 1, 'never overlap requests');
  requests[0].resolve(session('old'));
  await first;
  assert.equal(model.view.program, null);
  const second = model.compile(input);
  requests[1].resolve(session('new'));
  await second;
  assert.equal(model.view.program.id, 'new');
});

test('stale servers cannot silently omit the instruction reference', async () => {
  const { model, requests } = harness(loadCore().createDebugger);
  const compile = model.compile(input);
  requests[0].resolve({ ...session(), wasm: [{ text: 'local.get 0' }], docs: [] });
  await compile;
  assert.match(model.view.error, /restart/i);
  assert.equal(model.view.program, null);
});

test('old servers give actionable guidance without masking other compiler errors', async () => {
  for (const system of ['domain', 'denied', undefined]) {
    const { model, requests } = harness(loadCore().createDebugger);
    const compile = model.compile({ ...input, system });
    requests[0].reject(new Error('unsupported module section'));
    await compile;
    assert.match(model.view.error, /unsupported module section/);
    assert.equal(/restart/i.test(model.view.error), !!system);
    assert.equal(model.view.program, null);
  }
});

test('system sessions cannot request portable verification, even after reset', async () => {
  for (const profile of ['domain', 'denied']) {
    const { model, requests } = harness(loadCore().createDebugger);
    const ready = { ...state('ready'), system: { profile, launch: '18446744073709551615', domain: null } };
    const compile = model.compile({ ...input, system: profile, args: ['$launch'] });
    requests[0].resolve({ id: 'system', state: ready });
    await compile;
    assert.equal(model.view.program?.id, 'system');
    const check = model.verify();
    assert.equal(requests.length, 1);
    await check;
    const reset = model.step('reset');
    requests[1].resolve(ready);
    await reset;
    const checkAfterReset = model.verify();
    assert.equal(requests.length, 2);
    await checkAfterReset;
  }
});

test('a compile response cannot silently replace or ignore the requested system preset', async () => {
  for (const [requested, actual] of [['domain', undefined], ['denied', 'domain'], [undefined, 'domain']]) {
    const { model, requests } = harness(loadCore().createDebugger);
    const compile = model.compile({ ...input, system: requested });
    const reply = session();
    if (actual) reply.state.system = { profile: actual, launch: '17', domain: null };
    requests[0].resolve(reply);
    await compile;
    assert.equal(model.view.program, null);
    assert.match(model.view.error, /system preset/i);
  }
});

test('Run to IRQ keeps its stop condition across budgets and stops on entry', async () => {
  const { model, requests, scheduled } = harness(loadCore().createDebugger);
  const compile = model.compile(input);
  requests[0].resolve(session());
  await compile;
  model.run('run_to_irq');
  assert.equal(requests[1].payload.mode, 'run_to_irq');
  requests[1].resolve(state('budget'));
  await nextTurn();
  scheduled.shift()();
  assert.equal(requests[2].payload.mode, 'run_to_irq');
  requests[2].resolve(state('interrupt'));
  await nextTurn();
  assert.equal(model.view.running, false);
  assert.equal(scheduled.length, 0);
});

test('run continues on budget and pauses at a chunk boundary without dropping state', async () => {
  const { model, requests, scheduled } = harness(loadCore().createDebugger);
  const compile = model.compile(input);
  requests[0].resolve(session());
  await compile;
  model.toggleBreakpoint(4);
  model.run();
  assert.deepEqual(plain(requests[1].payload), { action: 'step', id: 'test', mode: 'run', breakpoints: [4] });
  requests[1].resolve(state('budget'));
  await nextTurn();
  assert.equal(scheduled.length, 1);
  scheduled.shift()();
  model.pause();
  requests[2].resolve({ pc: 8, stop: 'budget' });
  await nextTurn();
  assert.equal(model.view.state.pc, 8);
  assert.equal(model.view.running, false);
  assert.equal(scheduled.length, 0);
});

test('breakpoint stops run; reset preserves breakpoints and clears verification', async () => {
  const { model, requests, scheduled } = harness(loadCore().createDebugger);
  const compile = model.compile(input);
  requests[0].resolve(session());
  await compile;
  model.toggleBreakpoint(12);
  model.run();
  requests[1].resolve(state('breakpoint'));
  await nextTurn();
  assert.equal(model.view.running, false);
  assert.equal(scheduled.length, 0);
  const done = model.step('over');
  requests[2].resolve(state('done'));
  await done;
  await model.step('isa');
  assert.equal(requests.length, 3, 'terminal sessions cannot advance');
  const verify = model.verify();
  assert.deepEqual(plain(requests[3].payload), { action: 'verify', id: 'test' });
  requests[3].resolve({ status: 'match', detail: 'same' });
  await verify;
  const reset = model.step('reset');
  assert.deepEqual(plain(requests[4].payload), { action: 'step', id: 'test', mode: 'reset', breakpoints: [12] });
  requests[4].resolve(state('ready'));
  await reset;
  assert.equal(model.view.verification, null);
  assert.equal(model.view.state.stop, 'ready');
  assert.equal(model.view.breakpoints.has(12), true);
});

test('uncertain state after a failed step cannot be stepped again', async () => {
  const { model, requests } = harness(loadCore().createDebugger);
  const compile = model.compile(input);
  requests[0].resolve(session());
  await compile;
  const step = model.step('out');
  requests[1].reject(new Error('disconnected'));
  await step;
  assert.match(model.view.error, /disconnected/);
  assert.equal(model.view.program, null);
  await model.step('wasm');
  assert.equal(requests.length, 2);
});

test('breakpoints project only onto executable mapped boundaries, including PC zero', () => {
  const { breakpointMap } = loadCore();
  const wasm = [{ line: 5 }, { line: 5 }, { line: 0 }, { line: 7 }];
  const isa = [{ pc: 0, op: 0 }, { pc: 4, op: 0 }, { pc: 8, op: 1 }, { pc: 12, op: 2 }, { pc: 16, op: null }];
  const map = breakpointMap({ wasm, isa });
  assert.deepEqual(plain([...map.source]), [[5, 0]]);
  assert.deepEqual(plain([...map.wasm]), [[0, 0], [1, 8], [2, 12]]);
  assert.deepEqual(plain(map.words.get(0)), [0, 4]);
  assert.deepEqual(plain(map.ops.get(5)), [0, 1]);
  assert.deepEqual(plain(map.ops.get(7)), [3], 'preserve erased operations');
  assert.equal(map.ops.has(0), false);
});

test('raw slot inspection preserves all bits and shows negative zero', () => {
  const { bitViews } = loadCore();
  const bits = bitViews('0xffffffffffffffff').join(' ');
  assert.match(bits, /18446744073709551615/);
  assert.match(bits, /4294967295/);
  assert.match(bits, /-1\b/);
  assert.match(bitViews('0x8000000000000000').join(' '), /f64\s+-0/);
  assert.match(bitViews('0x000000003f800000').join(' '), /f32\s+1\b/);
});

test('only inspect a local if it is present in the active frame preview', () => {
  const { localValue, describeFunction } = loadCore();
  const s = { fp: 8, function: 0, stackBase: 2, stack: ['0x0', '0x1'], stop: 'step' };
  assert.equal(localValue(s, 0, 1), '0x0');
  assert.equal(localValue(s, 0, 0), undefined);
  assert.equal(localValue(s, 1, 1), undefined);
  assert.equal(localValue({ ...s, stop: 'done' }, 0, 1), undefined);
  const program = { functions: [{ name: 'double', sig: { params: ['i64'], results: ['i64'] } }] };
  assert.equal(describeFunction(program, 0), 'double(i64) → i64');
});

test('memory byte details use little endian and never read beyond the preview', () => {
  const { memoryByte } = loadCore();
  assert.match(memoryByte([65, 1, 0, 0], 0).join(' '), /321\b/);
  assert.match(memoryByte([65, 1, 0, 0], 0).join(' '), /A/);
  assert.doesNotMatch(memoryByte([0, 255], 1).join(' '), /u32/);
  assert.match(memoryByte([0, 255], 1).join(' '), /-1\b/);
});

test('show live operands only for the paused instruction, below-to-top', () => {
  const { liveInputs } = loadCore();
  const row = { pc: 8, op: 3, inputs: 2, text: 'i32.sub' };
  const state = { pc: 8, op: 3, stop: 'step', stack: ['0x99', '0x07', '0x03'] };
  assert.match(liveInputs(row, state), /a = 0x07.*b = 0x03/);
  assert.equal(liveInputs({ ...row, pc: 4 }, state), '');
  assert.equal(liveInputs(row, { ...state, stop: 'done' }), '');
  assert.equal(liveInputs({ ...row, inputs: null }, state), '');
});

test('argument strings survive with full precision and empty elements are rejected', () => {
  const { compileInput } = loadCore();
  assert.deepEqual(plain(compileInput('wat', ' (module) ', true, ' run ', ' -3, 0xffffffffffffffff ')), {
    language: 'wat', source: ' (module) ', optimized: false, entry: 'run', args: ['-3', '0xffffffffffffffff']
  });
  assert.deepEqual(plain(compileInput('rust', 'code', true, 'run', ' ').args), []);
  assert.throws(() => compileInput('rust', 'code', false, 'run', '1,,3'), /empty/i);
});

test('lesson picker loads the tested sources and only named permission profiles', () => {
  const { examples, compileInput } = loadCore();
  for (const [key, file] of Object.entries({ watBird:'birdsong.wat', rustRotate:'rotate.rs', watTail:'tail-sum.wat', watOverlap:'overlap.wat', watReplay:'domain.wat', watAuthority:'authority.wat', rustDrop:'drop.rs', watLifecycle:'lifecycle.wat' })) {
    const sample = examples[key];
    assert.ok(sample, key);
    assert.equal(sample.source, fs.readFileSync(join(__dirname, '../examples', file), 'utf8'));
    assert.equal(compileInput(sample.language, sample.source, false, 'run', sample.args, sample.system).system, sample.system);
  }
  assert.equal(compileInput('wat', 'source', false, 'run', '', 'probe').system, 'probe');
});

test('compile sends only named system presets and preserves the launch token', () => {
  const { compileInput } = loadCore();
  assert.equal(Object.hasOwn(compileInput('wat', 'code', false, 'run', '1', ''), 'system'), false);
  for (const system of ['domain', 'denied']) {
    assert.deepEqual(plain(compileInput('wat', 'code', false, 'run', '$launch', system)), {
      language: 'wat', source: 'code', optimized: false, entry: 'run', args: ['$launch'], system
    });
  }
  assert.throws(() => compileInput('wat', 'code', false, 'run', '$launch', 'all'), /system preset/i);
});

test('Create & run lessons load the exact source and dispatch preset', () => {
  const { examples, compileInput } = loadCore();
  const html = fs.readFileSync(join(__dirname, 'index.html'), 'utf8');
  assert.ok(html.includes('<option value="dispatch">Create &amp; run</option>'), 'missing system preset');
  for (const [key, file, label] of [
    ['rustDispatch', 'dispatch.rs', 'Rust · create and run'],
    ['watPrivateMemory', 'private-memory.wat', 'WAT · private memory'],
    ['watDispatchOnce', 'dispatch-once.wat', 'WAT · one launch, two attempts'],
  ]) {
    assert.ok(html.includes(`<option value="${key}">${label}</option>`), label);
    const { language, source, args, system } = examples[key];
    assert.equal(source, fs.readFileSync(join(__dirname, '../examples', file), 'utf8'));
    assert.equal(language, file.endsWith('.rs') ? 'rust' : 'wat');
    assert.equal(system, 'dispatch');
    assert.deepEqual(plain(compileInput(language, source, false, 'run', args, system).args), ['$launch']);
  }
});

test('dispatch status identifies the active context and separates the debugger-only child result', () => {
  const { describeSystem, describeChildResult } = loadCore();
  const suspended = { profile: 'dispatch', launch: '17', domain: '1', childState: 'suspended', childResult: null, active: 'parent', parentPc: 24 };
  assert.match(describeSystem(suspended), /Parent active.*Child 1 suspended/);
  assert.match(describeSystem({ ...suspended, active: 'child', childState: 'running' }), /Child active.*Child 1 running/);
  assert.equal(describeChildResult(suspended), '');
  const resumed = { ...suspended, childState: 'terminated', childResult: '-42' };
  assert.match(describeSystem(resumed), /Parent active.*Child 1 terminated/);
  assert.match(describeChildResult(resumed), /Child result: -42.*not returned to the parent/);
});

test('dispatch events do not carry IRQ labels', () => {
  const { describeContextEvent } = loadCore();
  for (const kind of ['child created', 'child scheduled', 'parent resumed']) {
    assert.equal(describeContextEvent({ tick: 1, pc: 32, kind }), `t1 · ${kind} · PC 0x20`);
  }
  assert.match(describeContextEvent({ tick: 2, pc: 32, kind: 'timer', source: 0 }), /IRQ 0/);
});

// Optional live check: C1_LAB_BIN=target/debug/c1-lab node --test web/client.test.cjs
test('the bundled system examples run under their Lab policies', {
  skip: !process.env.C1_LAB_BIN,
}, async t => {
  const { once } = require('node:events');
  const { spawn } = require('node:child_process');
  const { createInterface } = require('node:readline');
  const binary = process.env.C1_LAB_BIN;
  fs.accessSync(binary, fs.constants.X_OK);
  const server = spawn(binary, ['serve', '0'], { stdio: ['ignore', 'pipe', 'inherit'] });
  t.after(() => server.kill());
  const lines = createInterface({ input: server.stdout });
  const [origin] = await once(lines, 'line', { signal: AbortSignal.timeout(5000) });
  const post = async (body, expectedStatus = 200) => {
    const response = await fetch(`${origin}/api`, {
      method: 'POST', headers: { 'Content-Type': 'application/json', 'X-C1': '1', Origin: origin },
      body: JSON.stringify(body), signal: AbortSignal.timeout(10000),
    });
    const data = await response.json();
    assert.equal(response.status, expectedStatus, JSON.stringify(data));
    return data;
  };
  const served = await (await fetch(origin)).text();
  assert.equal(served === fs.readFileSync(join(__dirname, 'index.html'), 'utf8'), true, 'rebuild the binary after editing the UI');
  const { examples, compileInput, probeExample } = loadCore(served);
  const timer = examples.watInterrupt;
  assert.equal(timer?.timer, 4);
  assert.equal(timer.source, fs.readFileSync(join(__dirname, '../examples/interrupt.wat'), 'utf8'));
  const { id: irqId, isa: irqWords } = await post({ action: 'compile', config: { timer: timer.timer },
    ...compileInput(timer.language, timer.source, false, 'run', timer.args, timer.system) });
  const advance = (mode, breakpoints = []) => post({ action: 'step', id: irqId, mode, breakpoints });
  const irq = await advance('run_to_irq');
  assert.equal(irq.stop, 'interrupt');
  assert.equal(irq.machine.source, 0);
  assert.equal(irq.machine.irqSteps, 0);
  assert.equal(irq.machine.ticks, 4);
  assert.equal(irq.system.active, 'child');
  assert.equal(irq.system.childState, 'suspended');
  assert.equal(irqWords[irq.pc / 4].text, 'i32.mul');
  assert.deepEqual(irq.stack.map(Number), [6, 7]);
  const resume = await advance('isa_out');
  assert.equal(resume.stop, 'return');
  assert.equal(resume.pc, irq.pc);
  assert.deepEqual(resume.stack, irq.stack);
  const end = await advance('run_to_irq');
  assert.equal(end.stop, 'done');
  assert.equal(end.system.childResult, '42');
  assert.deepEqual(end.results, [end.system.domain, '0']);
  assert.equal(end.machine.returned, 1);
  const reset = await advance('reset');
  assert.equal((await advance('run_to_irq', [reset.pc])).stop, 'breakpoint');
  assert.equal((await advance('run')).system.childResult, '42');
  const run = async sample => {
    const input = compileInput(sample.language, sample.source, false, 'run', sample.args, sample.system);
    const { id } = await post({ action: 'compile', ...input });
    return post({ action: 'step', mode: 'run', id });
  };
  const rows = await post({ action: 'imports' });
  assert.equal(new Set(rows.map(row => row.word)).size, 26);
  for (const row of rows) {
    const sample = probeExample(row);
    assert.equal(sample.system, 'probe');
    const done = await run(sample);
    assert.deepEqual(done.results, row.results === 'i64 i32' ? ['0','1'] : [row.results === 'i64' ? '0' : '1'], row.name);
  }
  for (const [key, expected] of Object.entries({watBird:['13'], rustRotate:['40'], watTail:['21'], watOverlap:['4'], watAuthority:['0','0','0','1'], rustDrop:['0'], watLifecycle:['1','0','0','1']})) {
    assert.deepEqual((await run(examples[key])).results, expected, key);
  }
  const replay = await run(examples.watReplay);
  assert.deepEqual(replay.results, [replay.system.domain,'0','0','1']);
  for (const [key, childResult, results] of [
    ['rustDispatch', '42', done => [done.system.domain]],
    ['watPrivateMemory', '42', () => ['7']],
    ['watDispatchOnce', '21', () => ['0', '1']],
  ]) {
    const done = await run(examples[key]);
    assert.equal(done.stop, 'done', key);
    assert.equal(done.system.profile, 'dispatch', key);
    assert.match(done.system.domain, /^[1-9]\d*$/, key);
    assert.equal(done.system.active, 'parent', key);
    assert.equal(done.system.childState, 'terminated', key);
    assert.equal(done.system.childResult, childResult, key);
    assert.deepEqual(done.results, results(done), key);
    for (const kind of ['child created', 'child scheduled', 'parent resumed']) {
      const events = done.machine.events.filter(event => event.kind === kind);
      assert.equal(events.length, 1, `${key}: ${kind} occurs once`);
      assert.equal(events[0].source ?? null, null, `${key}: ${kind} is not an IRQ`);
    }
  }
  const privateMemory = examples.watPrivateMemory;
  const { id: privateId, state: privateReady } = await post({ action: 'compile',
    ...compileInput(privateMemory.language, privateMemory.source, false, 'run', privateMemory.args, privateMemory.system) });
  const privateStep = previous => post({ action: 'step', id: privateId, mode: 'isa', revision: previous.revision });
  let boundary = privateReady;
  for (let i = 0; i < 64 && boundary.system.childState === null; i++) boundary = await privateStep(boundary);
  assert.equal(boundary.system.active, 'parent');
  assert.equal(boundary.system.childState, 'suspended');
  assert.equal(boundary.system.childResult, null);
  assert.match(boundary.memory, /00000000  07 /);
  const child = await privateStep(boundary);
  assert.equal(child.system.active, 'child');
  assert.equal(child.system.childState, 'running');
  assert.equal(child.system.parentPc, boundary.pc);
  assert.equal(child.steps, boundary.steps, 'scheduling is its own boundary');
  assert.match(child.memory, /00000000  00 /);
  let returned = child, childWrote = false;
  for (let i = 0; i < 64 && returned.system.active === 'child'; i++) {
    childWrote ||= /00000000  2A /.test(returned.memory);
    returned = await privateStep(returned);
  }
  assert.equal(childWrote, true);
  assert.equal(returned.system.active, 'parent');
  assert.equal(returned.system.childResult, '42');
  assert.equal(returned.pc, boundary.pc);
  assert.deepEqual(returned.stack, boundary.stack, 'child result never enters the parent stack');
  assert.match(returned.memory, /00000000  07 /);
  for (const example of [examples.rustDomain, examples.watDomainDenied]) {
    const { language, source, args } = example;
    // A numeric argument checks import rejection, not rejection of $launch when off.
    const off = await post({ action: 'compile', ...compileInput(language, source, false, 'run', '1') }, 400);
    assert.match(off.error, /import/i);
    for (const profile of ['domain', 'denied']) {
      const { id, state: ready, wasm, isa, docs } = await post({
        action: 'compile', ...compileInput(language, source, false, 'run', args, profile),
      });
      assert.equal(ready.system.profile, profile);
      assert.match(ready.system.launch, /^\d+$/);
      assert.equal(ready.system.domain, null);
      assert.ok(wasm.some(row => docs[row.doc]) && isa.some(row => docs[row.doc]), 'instruction help remains available');
      const step = (mode, revision) => post({ action: 'step', id, mode, revision });
      const done = await step('run', ready.revision);
      assert.equal(done.stop, 'done', JSON.stringify(done));
      if (profile === 'domain') assert.match(done.system.domain, /^[1-9]\d*$/);
      else assert.equal(done.system.domain, null);
      const results = [done.system.domain ?? '0'];
      if (language === 'wat') results.push(profile === 'domain' ? '0' : '1');
      assert.deepEqual(done.results, results);
      assert.equal((await post({ action: 'verify', id, revision: done.revision })).status, 'unavailable');
      assert.equal((await step('reset', done.revision)).system.domain, null);
    }
  }
});
