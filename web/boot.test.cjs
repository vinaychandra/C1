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
  return vm.runInContext('({ createBoot, post, scenarioFromHash, mappedLocation, parseCommand, stopExplanation, taskCaption, eventWord, reuseCaption, ipcSnapshot: globalThis.ipcSnapshot })', ctx);
}
const plain = value => JSON.parse(JSON.stringify(value));
const state = (revision, fields = {}) => ({
  revision, boundary: 0, active: 'a', done: false,
  contexts: [{ key: 'a', image: 'application' }, { key: 'b', image: 'application' }],
  events: [], ...fields
});
const session = (current = state('r1')) => ({ id: 'board', images: {}, state: current });

function harness(scenario) {
  const { createBoot } = load();
  const requests = [];
  const model = createBoot(payload => new Promise((resolve, reject) => {
    requests.push({ payload: plain(payload), resolve, reject });
  }), undefined, scenario);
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

test('lifecycle startup uses a separate board request and serializes hash changes', async () => {
  const { scenarioFromHash } = load();
  assert.equal(scenarioFromHash(''), 'first');
  assert.equal(scenarioFromHash('#first-boot'), 'first');
  assert.equal(scenarioFromHash('#lifecycle#other'), 'first');
  const { model, requests } = harness(scenarioFromHash('#lifecycle'));
  const opening = model.open();
  assert.deepEqual(requests[0].payload, { action: 'boot', scenario: 'lifecycle' });
  model.selectScenario('first');
  model.selectScenario('lifecycle');
  model.selectScenario('first');
  assert.equal(requests.length, 1);
  requests[0].resolve({ ...session(), sample: 'pub fn run() -> u32 { 42 }' });
  await new Promise(setImmediate);
  assert.deepEqual(requests[1].payload, { action: 'boot' });
  assert.equal(model.state, null);
  requests[1].resolve(session(state('first')));
  await opening;
  assert.equal(model.scenario, 'first');
  assert.equal(model.state.revision, 'first');
});

test('IPC opens with default operands and mode after a pending scenario change', async () => {
  const { scenarioFromHash } = load();
  assert.equal(scenarioFromHash('#ipc'), 'ipc');
  const { model, requests } = harness('lifecycle');
  const opening = model.open();
  model.selectScenario(scenarioFromHash('#ipc'));
  assert.equal(requests.length, 1);
  requests[0].resolve(session());
  await new Promise(setImmediate);
  assert.deepEqual(requests[1].payload, {
    action: 'boot', scenario: 'ipc', ipc: { left: 6, right: 7, mode: 'normal' }
  });
  requests[1].resolve(session(state('ipc')));
  await opening;
  assert.equal(model.scenario, 'ipc');
  assert.equal(model.canLoad(), false);
});

test('invalid IPC edits leave revision, images, pin and breakpoints intact', async () => {
  const { model, requests } = harness('ipc');
  const opening = model.open();
  const board = session();
  requests[0].resolve(board);
  await opening;
  model.inspect('b');
  model.toggleBreakpoint('b', 4);
  for (const value of ['', ' ', '-1', '+2', '3.5', '1e2', '0xff', '4294967296']) {
    await model.newIpcBoard(value, '7', 'normal');
    await model.newIpcBoard('7', value, 'normal');
    assert.equal(requests.length, 1);
    assert.match(model.ipcError, /0.*4,294,967,295/);
  }
  await model.newIpcBoard('6', '7', 'other');
  assert.match(model.ipcError, /mode/i);
  assert.equal(requests.length, 1);
  assert.equal(model.state, board.state);
  assert.equal(model.images, board.images);
  assert.equal(model.context.key, 'b');
  assert.equal(model.isBreakpoint('b', 4), true);
  assert.equal(model.canStep('event'), true);
});

test('IPC settings apply only to a new board; reset and seek replay the same board', async () => {
  for (const mode of ['normal', 'stale', 'revoke', 'failure']) {
    const { model, requests } = harness('ipc');
    const opening = model.open();
    requests[0].resolve(session());
    await opening;
    const fresh = model.newIpcBoard('4294967295', '0', mode);
    assert.deepEqual(requests[1].payload, {
      action: 'boot', scenario: 'ipc', ipc: { left: 4294967295, right: 0, mode }
    });
    const ipc = { ...requests[1].payload.ipc, accepted: [0, 0] };
    requests[1].resolve({ ...session(state('r2', { ipc, done: true, boundary: 8, events: [{ boundary: 5 }] })), id: 'new' });
    await fresh;
    model.inspect('b');
    model.toggleBreakpoint('b', 4);
    const seek = model.step('seek', 5);
    assert.deepEqual(requests[2].payload, {
      action: 'bootstep', id: 'new', revision: 'r2', mode: 'seek', target: 5,
      breakpoints: [{ context: 'b', pc: 4 }]
    });
    requests[2].resolve(state('r3', { ipc: { ...ipc, accepted: [0] }, boundary: 5 }));
    await seek;
    assert.deepEqual(model.state.ipc.accepted, [0]);
    const reset = model.step('reset');
    assert.deepEqual(requests[3].payload, {
      action: 'bootstep', id: 'new', revision: 'r3', mode: 'reset', breakpoints: [{ context: 'b', pc: 4 }]
    });
    requests[3].resolve(state('r4', { ipc: { ...ipc, accepted: [] } }));
    await reset;
    assert.deepEqual(model.state.ipc.accepted, []);
    assert.equal(model.context.key, 'b');
  }
});

test('IPC inspector distinguishes B’s tagged write from the results A accepted', () => {
  const { ipcSnapshot } = load();
  assert.equal(typeof ipcSnapshot, 'function');
  const initial = {
    left: 6, right: 7, mode: 'stale', request: 0, reply: null, replyId: null, accepted: [],
    status: 'Ready', requestAccess: false, replyAccess: false, early: 0, stale: 0, revoked: 0
  };
  const idle = ipcSnapshot(initial);
  assert.equal(idle.request, 'Not started');
  assert.equal(idle.written, '—');
  assert.equal(idle.received, '—');
  assert.equal(idle['request-access'], 'Not granted');
  assert.equal(idle['reply-access'], 'Not granted');
  const rejected = ipcSnapshot({
    ...initial, request: 2, reply: 0, replyId: 1, accepted: [19], status: 'Ignored old tag',
    requestAccess: true, replyAccess: false, early: 1, stale: 1, revoked: 2
  });
  assert.equal(rejected.board, 'x = 6 · y = 7 · Stale reply tag');
  assert.equal(rejected.status, 'Ignored old tag');
  assert.equal(rejected.request, 'Call 2 of 2');
  assert.equal(rejected.written, '0 · tag #1');
  assert.equal(rejected.received, '#1: 19'); // Deliberately not x*y: only observed results may be shown.
  assert.equal(rejected['request-access'], 'Live · read-only');
  assert.equal(rejected['reply-access'], 'Not granted');
  assert.deepEqual([rejected.early, rejected.stale, rejected.revoked], [1, 1, 2]);
  const recovered = ipcSnapshot({ ...initial, request: 2, reply: 0, replyId: 2, accepted: [19, 0], replyAccess: true });
  assert.equal(recovered.received, '#1: 19 · #2: 0');
  assert.equal(recovered['reply-access'], 'Live · write-only');
  const failed = ipcSnapshot({ ...initial, mode: 'failure', request: 2, accepted: [19], status: 'B trapped; A timed out' });
  assert.equal(failed.status, 'B trapped; A timed out');
  assert.equal(failed.received, '#1: 19');
});

test('loader admission leaves dispatch to the guest and reset to board replay', async () => {
  const { model, requests } = harness('lifecycle');
  const sample = 'pub extern "C" fn run() -> u32 { 42 }';
  const source = sample.replace('42', '17');
  const opening = model.open();
  requests[0].resolve({ ...session(), sample });
  await opening;
  assert.equal(model.sample, sample);
  assert.equal(model.canLoad(), false);
  model.toggleBreakpoint('a', 12);
  const running = model.step('run');
  assert.equal(requests[1].payload.mode, 'run');
  requests[1].resolve(state('loader', { boundary: 70, stop: 'loader', awaitingProgram: true }));
  await running;
  assert.equal(model.canStep('run'), false);
  assert.equal(model.canStep('event'), false);
  assert.equal(model.canStep('reset'), true);
  assert.equal(model.canLoad(), true);

  const loading = model.load(source);
  await model.load(source);
  assert.equal(requests.length, 3);
  assert.deepEqual(requests[2].payload, { action: 'bootload', id: 'board', revision: 'loader', source });
  const contexts = [...state('').contexts, { key: 'c', status: 'reserved', image: 'replacement' }];
  const images = { replacement: { source } };
  requests[2].resolve({ id: 'board', images, state: state('admitted', { boundary: 70, contexts }) });
  await loading;
  assert.equal(model.images, images);
  assert.equal(model.state.active, 'a');
  assert.equal(model.state.contexts.at(-1).status, 'reserved');
  assert.equal(model.canLoad(), false);
  assert.equal(model.canStep('event'), true);
  assert.equal(model.canStep('run'), true);
  assert.equal(model.accepted, true);

  model.inspect('c');
  model.toggleBreakpoint('c', 0);
  const resetting = model.step('reset');
  assert.deepEqual(requests[3].payload, {
    action: 'bootstep', id: 'board', revision: 'admitted', mode: 'reset',
    breakpoints: [{ context: 'a', pc: 12 }, { context: 'c', pc: 0 }]
  });
  requests[3].resolve(state('replayed', { stop: 'ready', contexts }));
  await resetting;
  assert.equal(model.context.key, 'c');
  assert.equal(model.isBreakpoint('c', 0), true);
  assert.equal(model.images, images);
  assert.equal(model.accepted, true);

  const fresh = model.open();
  requests[4].resolve({ ...session(state('fresh')), sample });
  await fresh;
  assert.equal(model.accepted, false);
  assert.equal(model.images.replacement, undefined);
});

test('a rejected Rust compile keeps the loader and retries with the same revision', async () => {
  const paused = state('loader', { boundary: 70, stop: 'loader', awaitingProgram: true });
  const requests = [];
  const { createBoot, post } = load(async (url, { body }) => {
    const payload = JSON.parse(body);
    requests.push(payload);
    if (payload.action === 'bootload' && requests.length === 2) {
      return { ok: false, status: 400, json: async () => ({ error: 'error: expected `;`' }) };
    }
    return { ok: true, json: async () => session(requests.length === 1 ? paused : state('admitted')) };
  });
  const model = createBoot(post, undefined, 'lifecycle');
  await model.open();
  model.toggleBreakpoint('a', 12);
  const images = model.images;
  await model.load('bad Rust');
  assert.equal(model.state, paused);
  assert.equal(model.images, images);
  assert.equal(model.isBreakpoint('a', 12), true);
  assert.equal(model.error, 'error: expected `;`');
  assert.equal(model.canLoad(), true);
  await model.load('fixed Rust');
  assert.equal(model.error, '');
  assert.deepEqual(requests.slice(1), ['bad Rust', 'fixed Rust'].map(source => ({
    action: 'bootload', id: 'board', revision: 'loader', source
  })));
});

test('a stale or lost admission reply invalidates the loader pause', async () => {
  for (const status of [409, null]) {
    const { createBoot, post } = load(async (url, { body }) => {
      if (JSON.parse(body).action === 'boot') return {
        ok: true, json: async () => session(state('loader', { stop: 'loader', awaitingProgram: true }))
      };
      if (status == null) throw new Error('offline');
      return { ok: false, status, json: async () => ({ error: 'stale revision' }) };
    });
    const model = createBoot(post, undefined, 'lifecycle');
    await model.open();
    await model.load('pub fn run() -> u32 { 1 }');
    assert.equal(model.state, null);
    assert.equal(model.canLoad(), false);
    assert.match(model.error, status === 409 ? /out of date.*fresh board/i : /offline.*fresh board/i);
  }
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
  assert.equal(parseCommand('Run to loader'), 'run');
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

test('a terminal fault still exposes its cause and a snapshot with no context on the CPU', async () => {
  const { stopExplanation } = load();
  const { model, requests } = harness('lifecycle');
  const opening = model.open();
  requests[0].resolve(session());
  await opening;
  const workerFault = { kind: 'fault', boundary: 5, text: 'App B trapped; scheduler took over.' };
  const stepping = model.step('event');
  requests[1].resolve(state('worker-fault', { boundary: 5, stop: 'event', events: [workerFault] }));
  await stepping;
  assert.equal(stopExplanation(model.state), workerFault.text);
  assert.equal(model.canStep('run'), true);

  const running = model.step('run');
  const fault = { kind: 'fault', boundary: 6, text: 'Scheduler trapped.' };
  requests[2].resolve(state('terminal', {
    boundary: 6, active: null, stop: 'fault', done: true, events: [workerFault, fault]
  }));
  await running;
  assert.equal(stopExplanation(model.state), fault.text);
  assert.equal(model.canStep('run'), false);
  assert.equal(model.context.key, 'a');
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

test('reuse shows observed bytes only after publication, and distinguishes a fault from a result', () => {
  const { taskCaption, reuseCaption } = load();
  assert.equal(taskCaption({status:'released',faulted:true}), 'released · fault');
  assert.equal(reuseCaption(null), '');
  const b = {offset: 16384, before:'A5A5A5A5', after:null, samePage:null};
  assert.match(reuseCaption(b), /0x4000.*A5A5A5A5/);
  assert.doesNotMatch(reuseCaption(b), /same page/);
  assert.match(reuseCaption({...b, after:'00000000',samePage:true}), /same page.*00000000/);
  assert.doesNotMatch(reuseCaption({...b, after:'FFEEDDCC',samePage:false}), /same page/);
});
test('Next message skips scheduler work only on the service board', async () => {
  const { createBoot, parseCommand } = load();
  assert.equal(parseCommand('Next message'), 'message');
  const calls = [];
  const model = createBoot(async req => { calls.push(req); return session(); });
  await model.open();
  assert.equal(model.canStep('message'), false);
  await model.selectScenario('ipc');
  assert.equal(model.canStep('message'), true);
  await model.step('message');
  assert.equal(calls.at(-1).mode, 'message');
});
test('a cancelled request is not rendered as the numeric error sentinel', () => {
  const { taskCaption } = load();
  assert.equal(taskCaption({status:'released',outcome:'Cancelled',result:'4294967296'}), 'released · Cancelled');
});
test('IPC inspector distinguishes permission from a mapped window and explains a rejected write', () => {
  const { ipcSnapshot }=load();
  const view=ipcSnapshot({mode:'revoke',left:6,right:7,accepted:[42],request:2,requestAccess:true,requestMapped:false,replyAccess:false,replyMapped:true,status:'Cancelled',fault:'Late reply store blocked'});
  assert.match(view['request-access'],/Granted · not mapped/);
  assert.match(view['reply-access'],/Revoked/);
  assert.match(view.status,/Late reply store blocked/);
});

const appExamples = {
  examples: ['rust', 'wat', 'rust', 'wat'].map((language, i) => ({
    key: `starter${i}`, title: `Starter ${i}`, detail: `Detail ${i}`,
    language, source: `private ${i}`, args: i === 1 ? ['4294967295'] : []
  })),
  shared: [{ language: 'wat', source: 'sender', args: [] }, { language: 'wat', source: 'receiver', args: [] }]
};
const appState = (revision, fields = {}) => state(revision, {
  apps: { profile: 'base', shared: false, count: 3, mailbox: null }, ...fields
});
const program = ({ language, source, args }) => ({ language, source, args });

test('opening Phase 4 fetches starters once and builds the first three paused', async () => {
  const { scenarioFromHash } = load();
  assert.equal(scenarioFromHash('#apps'), 'apps');
  const { model, requests } = harness('apps');
  const opening = model.open();
  assert.deepEqual(requests[0].payload, { action: 'appexamples' });
  requests[0].resolve(appExamples);
  await new Promise(setImmediate);
  assert.deepEqual(requests[1].payload, { action: 'boot', scenario: 'apps', apps: {
    profile: 'base', shared: false, programs: appExamples.examples.slice(0, 3).map(program)
  }});
  requests[1].resolve(session(appState('paused')));
  await opening;
  assert.equal(model.state.revision, 'paused');
  assert.equal(model.appDirty, false);
  assert.equal(requests.length, 2);
});

test('leaving while starter data loads defers the first paused build until Phase 4 is opened again', async () => {
  const { model, requests } = harness('apps');
  const opening = model.open();
  model.selectScenario('first');
  requests[0].resolve(appExamples);
  await new Promise(setImmediate);
  assert.deepEqual(requests[1].payload, { action: 'boot' });
  requests[1].resolve(session());
  await opening;
  const returning = model.selectScenario('apps');
  assert.equal(requests[2]?.payload.scenario, 'apps');
  requests[2].resolve(session(appState('initial')));
  await returning;
  assert.equal(requests.length, 3);
});

async function mountedApps(request) {
  const calls = [];
  const { createBoot } = load();
  const model = createBoot(async payload => {
    calls.push(plain(payload));
    if (payload.action === 'appexamples') return appExamples;
    if (calls.length === 2) return session(appState('initial'));
    return request(payload);
  }, undefined, 'apps');
  await model.open();
  return { model, calls };
}

test('switching slots, removing C and trying the shared pair preserve draft banks', async () => {
  const { model } = await mountedApps();
  model.editApp(0, 'source', 'unsaved A');
  model.useAppStarter(1, 'starter3');
  model.editApp(2, 'source', 'unsaved C');
  model.setAppC(false);
  assert.equal(model.appDrafts.length, 2);
  model.setAppC(true);
  model.useSharedPair();
  assert.equal(model.appShared, true);
  assert.deepEqual(plain(model.appDrafts.map(d => d.source)), ['sender', 'receiver']);
  model.setAppC(true);
  assert.equal(model.appDrafts.length, 2);
  model.editApp(1, 'source', 'edited receiver');
  model.usePrivateApps();
  assert.deepEqual(plain(model.appDrafts.map(d => d.source)), ['unsaved A', 'private 3', 'unsaved C']);
  model.useSharedPair();
  assert.equal(model.appDrafts[1].source, 'edited receiver');
  assert.equal(model.state.revision, 'initial');
  assert.equal(model.appDirty, true);
});

test('build validates decimal i32 args before sending an explicit profile and run request', async () => {
  const { model, calls } = await mountedApps(payload => {
    if (payload.action === 'boot') return { ...session(appState('compiled')), id: 'new' };
    return appState('ran');
  });
  for (const bad of ['1,,2', '1,', '0x10', '2.5', '1e3', '-2147483649', '4294967296', '1,2,3,4,5']) {
    model.editApp(0, 'args', bad);
    await model.buildApps(true);
    assert.match(model.appError, /App A.*i32/);
    assert.equal(calls.length, 2);
    assert.equal(model.state.revision, 'initial');
  }
  model.setAppC(false);
  model.setAppProfile('extended');
  model.editApp(0, 'language', 'wat');
  model.editApp(0, 'args', ' -2147483648 , 4294967295, +00, -0 ');
  await model.buildApps(true);
  assert.deepEqual(calls.slice(2), [
    { action: 'boot', scenario: 'apps', apps: { profile: 'extended', shared: false, programs: [
      { language: 'wat', source: 'private 0', args: ['-2147483648', '4294967295', '0', '0'] }, program(appExamples.examples[1])
    ] } },
    { action: 'bootstep', mode: 'run', id: 'new', revision: 'compiled', breakpoints: [] }
  ]);
  assert.equal(model.state.revision, 'ran');
  assert.equal(model.appError, '');
  assert.equal(model.appDirty, false);
});

test('HTTP 400 leaves the compiled board, pin and breakpoints available for replay', async () => {
  const { model, calls } = await mountedApps(payload => {
    if (payload.action === 'boot') throw Object.assign(new Error('<compiler diagnostic>'), { status: 400 });
    return appState('reset');
  });
  const before = model.state, images = model.images;
  model.inspect('b');
  model.toggleBreakpoint('b', 4);
  model.editApp(1, 'source', 'broken');
  await model.buildApps(false);
  assert.equal(model.appError, '<compiler diagnostic>');
  assert.equal(model.state, before);
  assert.equal(model.images, images);
  assert.equal(model.context.key, 'b');
  assert.equal(model.isBreakpoint('b', 4), true);
  assert.equal(model.appDirty, true);
  await model.step('reset');
  assert.deepEqual(calls.at(-1), { action: 'bootstep', id: 'board', revision: 'initial', mode: 'reset', breakpoints: [{ context: 'b', pc: 4 }] });
  assert.equal(model.appDrafts[1].source, 'broken');
  assert.equal(model.appDirty, true);
});

test('comparison targets the compiled private board even when the shared draft is selected', async () => {
  const reports = [{ status: 'match', detail: 'result 42' }, { status: 'mismatch', detail: '<difference>' }];
  const { model, calls } = await mountedApps(payload => {
    if (payload.action === 'appcompare') return { reports };
    return session(appState('shared', { apps: { shared: true, profile: 'base', count: 2, mailbox: '00' } }));
  });
  model.useSharedPair();
  const before = model.state;
  assert.equal(calls.length, 2); // Never compare automatically.
  await model.compareApps();
  assert.deepEqual(calls[2], { action: 'appcompare', id: 'board', revision: 'initial' });
  assert.equal(model.state, before);
  assert.deepEqual(plain(model.appReports), reports);
  await model.buildApps(false);
  assert.deepEqual(calls[3].apps, { profile: 'base', shared: true, programs: appExamples.shared });
  assert.equal(model.appReports, null);
  model.usePrivateApps();
  await model.compareApps();
  assert.equal(calls.length, 4);
});

// Mount the shipped inline script against a tiny DOM double. Unknown IDs fail instead
// of silently masking wiring errors; the API fixtures supply state, not rendering.
function bootDom(reply) {
  const html = readFileSync(join(__dirname, 'boot.html'), 'utf8');
  class Node {
    children = []; attrs = {}; listeners = {}; dataset = {}; hidden = false; disabled = false;
    classList = { toggle() {}, add() {} };
    writes = 0; stored = ''; textContent = '';
    get value() { return this.stored; }
    set value(value) { this.stored = String(value); this.writes++; }
    append(...nodes) { this.children.push(...nodes); }
    replaceChildren(...nodes) { this.children = nodes; }
    querySelector() { return null; }
    setAttribute(key, value) { this.attrs[key] = value; }
    removeAttribute(key) { delete this.attrs[key]; }
    focus() {}
    addEventListener(name, fn) { this.listeners[name] = fn; }
    fire(name, props = {}) { return this.listeners[name]?.({ target: this, preventDefault() {}, ...props }); }
  }
  const nodes = new Map([...html.matchAll(/\bid="([\w-]+)"/g)].map(([, id]) => [id, new Node()]));
  const get = id => { assert.ok(nodes.has(id), `missing #${id}`); return nodes.get(id); };
  const controls = [...html.matchAll(/<button[^>]+data-mode="([\w-]+)"[^>]*>/g)].map(([tag, mode]) => {
    const id = tag.match(/\bid="([\w-]+)"/)?.[1];
    const node = id ? get(id) : new Node();
    node.dataset.mode = mode;
    return node;
  });
  const document = { getElementById: get, createElement: () => new Node(), querySelectorAll: () => controls };
  const location = { hash: '#apps' }, window = new Node();
  const fetch = async (_url, options) => {
    const payload = JSON.parse(options.body);
    const data = await reply(payload);
    return { ok: !data.error, status: data.error ? 400 : 200, json: async () => data };
  };
  vm.runInNewContext(html.match(/<script>([\s\S]*?)<\/script>/)[1], { fetch, document, location, window });
  return { get, controls, location, window };
}

const visualBoard = current => ({ id: 'board', state: current, images: {
  application: { source: '(module)', isa: [], wasm: [] }
} });
const visualState = (revision, fields = {}) => appState(revision, {
  stop: 'ready', tick: 4, interrupts: 2,
  contexts: ['a', 'b', 'c'].map(key => ({ key, label: `App ${key.toUpperCase()}`, image: 'application', status: 'suspended',
    pc: 0, stack: [], frames: [], globals: [], memory: '', result: null, trap: null })), ...fields
});

test('Phase 4 editor keeps typed text and does not rewrite the active textarea across renders', async () => {
  const { get, controls, location, window } = bootDom(async payload => {
    if (payload.action === 'appexamples') return appExamples;
    if (payload.action === 'bootstep') return visualState('stepped');
    return visualBoard(visualState('paused'));
  });
  await new Promise(setImmediate);
  const editor = get('apps-source');
  assert.equal(editor.value, 'private 0');
  assert.equal(get('apps-starter-detail').textContent, 'Detail 0');
  editor.value = '<unsaved A>';
  const writes = editor.writes;
  editor.fire('input');
  await controls.find(node => node.dataset.mode === 'event').fire('click');
  await new Promise(setImmediate);
  assert.equal(editor.writes, writes);
  assert.match(get('apps-draft-status').textContent, /unbuilt/i);
  get('app-tab-b').fire('click');
  assert.equal(editor.value, 'private 1');
  assert.equal(get('apps-starter-detail').textContent, 'Detail 1');
  editor.value = 'unsaved B';
  editor.fire('input');
  get('app-tab-a').fire('click');
  assert.equal(editor.value, '<unsaved A>');
  location.hash = '#first-boot';
  window.fire('hashchange');
  await new Promise(setImmediate);
  location.hash = '#apps';
  window.fire('hashchange');
  await new Promise(setImmediate);
  assert.equal(editor.value, '<unsaved A>');
  get('app-tab-b').fire('click');
  assert.equal(editor.value, 'unsaved B');
});

test('Phase 4 renders live zero, trap code, IRQs and a mailbox without reading the editor', async () => {
  const current = visualState('initial');
  const shared = { ...current, apps: { shared: true, count: 2, profile: 'extended', mailbox: '0012A0' }, contexts: [
    { ...current.contexts[0], result: '0', status: 'released' },
    { ...current.contexts[1], trap: 0, faulted: true, status: 'released' }
  ] };
  const { get } = bootDom(async payload => {
    if (payload.action === 'appexamples') return appExamples;
    return visualBoard(payload.apps?.shared ? shared : current);
  });
  await new Promise(setImmediate);
  get('apps-shared').fire('click');
  assert.match(get('apps-memory').textContent, /Private/i); // Still the old live board.
  get('apps-form').fire('submit', { submitter: get('apps-pause') });
  await new Promise(setImmediate);
  assert.match(get('apps-memory').textContent, /00 12 A0/);
  assert.match(get('apps-live-config').textContent, /Extended.*2 apps.*shared/i);
  assert.match(get('apps-result-a').textContent, /returned 0/i);
  assert.match(get('apps-result-b').textContent, /trap 0/i);
  assert.equal(get('apps-outcome-c').hidden, true);
  assert.equal(get('interrupts').textContent, 2);
  assert.equal(get('apps-compare').disabled, true);
});
