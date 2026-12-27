// Run with node --test web/client.test.cjs. No server or npm dependencies.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const { join } = require('node:path');

function loadCore() {
  const html = fs.readFileSync(join(__dirname, 'index.html'), 'utf8');
  const script = html.match(/<script>([\s\S]*?)<\/script>/)[1];
  const ctx = vm.createContext({ AbortSignal, setTimeout, clearTimeout });
  // Do not mount the DOM in the test runner. Parse the entire inline script.
  vm.runInContext(script, ctx);
  return vm.runInContext('({ createDebugger, breakpointMap, compileInput })', ctx);
}
const plain = value => JSON.parse(JSON.stringify(value));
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
});

test('argument strings survive with full precision and empty elements are rejected', () => {
  const { compileInput } = loadCore();
  assert.deepEqual(plain(compileInput('wat', ' (module) ', true, ' run ', ' -3, 0xffffffffffffffff ')), {
    language: 'wat', source: ' (module) ', optimized: false, entry: 'run', args: ['-3', '0xffffffffffffffff']
  });
  assert.deepEqual(plain(compileInput('rust', 'code', true, 'run', ' ').args), []);
  assert.throws(() => compileInput('rust', 'code', false, 'run', '1,,3'), /empty/i);
});
