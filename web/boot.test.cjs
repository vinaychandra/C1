// Run with node --test web/boot.test.cjs; no npm dependencies or server needed.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const { readFileSync, existsSync } = require('node:fs');
const { join } = require('node:path');
const vm = require('node:vm');

function load(fetch) {
  const path = join(__dirname, 'boot.html');
  assert.ok(existsSync(path), 'First Boot debugger page is missing');
  const html = readFileSync(path, 'utf8');
  const ctx = vm.createContext({ fetch });
  vm.runInContext(html.match(/<script>([\s\S]*?)<\/script>/)[1], ctx);
  return vm.runInContext('({ createBoot, post, mappedLocation, parseCommand, stopExplanation, taskCaption, eventWord })', ctx);
}
const plain = value => JSON.parse(JSON.stringify(value));
const state = (revision, fields = {}) => ({
  revision, boundary: 0, active: 'a', done: false,
  contexts: [{ key: 'a', image: 'application' }, { key: 'b', image: 'application' }],
  events: [], ...fields
});
const session = (current = state('r1')) => ({ id: 'board', images: {}, state: current });

function harness() {
  const { createBoot } = load();
  const requests = [];
  const model = createBoot(payload => new Promise((resolve, reject) => {
    requests.push({ payload: plain(payload), resolve, reject });
  }));
  return { model, requests };
}

test('open and step use the separate board session and serialize mutations', async () => {
  const { model, requests } = harness();
  const opening = model.open();
  assert.deepEqual(requests[0].payload, { action: 'boot' });
  assert.equal(model.busy, true);
  requests[0].resolve(session());
  await opening;
  const running = model.step('event');
  await model.step('irq');
  await model.open();
  assert.equal(requests.length, 2);
  assert.deepEqual(requests[1].payload, {
    action: 'bootstep', id: 'board', revision: 'r1', mode: 'event', breakpoints: []
  });
  requests[1].resolve(state('r2', { boundary: 4 }));
  await running;
  assert.equal(model.state.revision, 'r2');
  assert.equal(model.busy, false);
});

test('inspection does not change the CPU and same-address breakpoints stay context-specific', async () => {
  const { model, requests } = harness();
  const opening = model.open();
  requests[0].resolve(session());
  await opening;
  model.toggleBreakpoint('a', 0);
  model.inspect('b');
  model.toggleBreakpoint('b', 0);
  model.toggleBreakpoint('a', 0);
  assert.equal(model.context.key, 'b');
  assert.equal(model.state.active, 'a');
  assert.equal(requests.length, 1);
  const stepping = model.step('isa');
  assert.deepEqual(requests[1].payload.breakpoints, [{ context: 'b', pc: 0 }]);
  requests[1].resolve(state('r2', { active: 'b' }));
  await stepping;
  model.inspect('');
  assert.equal(model.context.key, 'b');
});

test('idle completion enables only backward operations and reset', async () => {
  const { model, requests } = harness();
  const opening = model.open();
  requests[0].resolve(session(state('final', { done: true, boundary: 10, events: [{ boundary: 3 }] })));
  await opening;
  await model.step('event');
  await model.step('seek', 10);
  await model.step('seek', 4);
  assert.equal(requests.length, 1);
  assert.ok(model.canStep('reset'));
  assert.ok(model.canStep('back'));
  const rewind = model.step('seek', 3);
  assert.deepEqual(requests[1].payload, {
    action: 'bootstep', id: 'board', revision: 'final', mode: 'seek', breakpoints: [], target: 3
  });
  requests[1].resolve(state('rewound', { boundary: 3 }));
  await rewind;
  assert.ok(model.canStep('run'));
});

test('stale or lost mutation replies disable the snapshot until a fresh load', async () => {
  for (const rejection of [Object.assign(new Error('outdated revision'), { stale: true }), new Error('offline')]) {
    const { model, requests } = harness();
    const opening = model.open();
    requests[0].resolve(session());
    await opening;
    const stepping = model.step('run');
    requests[1].reject(rejection);
    await stepping;
    assert.equal(model.state, null);
    assert.match(model.error, /fresh board/i);
    assert.equal(model.canStep('reset'), false);
    const reload = model.open();
    requests[2].resolve(session(state('fresh')));
    await reload;
    assert.equal(model.state.revision, 'fresh');
    assert.equal(model.error, '');
  }
});

test('mapping accepts PC zero and Wasm index zero without mapping native-only words', () => {
  const { mappedLocation } = load();
  const image = { isa: [{ pc: 0, op: 0 }, { pc: 4, op: null }], wasm: [{ offset: 22, line: 2 }] };
  assert.deepEqual(plain(mappedLocation(image, 0)), { pc: 0, op: 0, line: 2 });
  assert.deepEqual(plain(mappedLocation(image, 4)), { pc: 4, op: null, line: null });
  assert.equal(mappedLocation(image, null), null);
  image.wasm[0].line = 0;
  assert.equal(mappedLocation(image, 0).line, null);
});

test('the command box accepts only debugger commands', () => {
  const { parseCommand } = load();
  for (const mode of ['isa', 'wasm', 'source', 'event', 'irq', 'run', 'back', 'reset']) {
    assert.equal(parseCommand(mode.toUpperCase()), mode);
  }
  assert.equal(parseCommand('  Run   to IRQ  '), 'irq');
  assert.equal(parseCommand('event; reset'), null);
  assert.equal(parseCommand('seek 4'), null);
  assert.equal(parseCommand('constructor'), null);
});

test('only a same-boundary event explains the current stop', () => {
  const { stopExplanation } = load();
  const events = [{ boundary: 5, text: 'Timer accepted before fetch.' }];
  assert.equal(stopExplanation({ boundary: 5, stop: 'irq', events }), events[0].text);
  assert.match(stopExplanation({ boundary: 6, stop: 'step', events }), /execution boundary/);
  assert.match(stopExplanation({ boundary: 6, stop: 'breakpoint', events }), /before the marked C1/);
});

test('POST uses the lab guard and classifies HTTP 409', async () => {
  const { post } = load(async (url, options) => {
    assert.equal(url, '/api');
    assert.equal(options.method, 'POST');
    assert.equal(options.mode, 'same-origin');
    assert.equal(options.redirect, 'error');
    assert.deepEqual(plain(options.headers), { 'Content-Type': 'application/json', 'X-C1': '1' });
    assert.equal(options.body, '{"action":"boot"}');
    return { ok: false, status: 409, json: async () => ({ error: 'stale' }) };
  });
  await assert.rejects(post({ action: 'boot' }), { stale: true, message: 'stale' });
});

test('context overview distinguishes the active CPU, suspended PC and a released result', () => {
  const { taskCaption, eventWord } = load();
  assert.equal(taskCaption({ status: 'running', pc: 0 }), 'running · 0x0');
  assert.equal(taskCaption({ status: 'suspended', pc: 84 }), 'suspended · 0x54');
  assert.equal(taskCaption({ status: 'released', pc: null, result: '0' }), 'released · result 0');
  const images = { handler: { isa: [{ pc: 0, text: 'irq.schedule' }] } };
  const contexts = [{ key: 'handler', image: 'handler' }];
  const event = { context: 'handler', pc: 0, kind: 'schedule' };
  assert.equal(eventWord(event, contexts, images), 'irq.schedule');
  assert.equal(eventWord({ ...event, kind: 'irq' }, contexts, images), 'before fetch');
});
