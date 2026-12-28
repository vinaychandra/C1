// Run with node --test web/privacy.test.cjs; exercises the page script without a server.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const { existsSync, readFileSync } = require('node:fs');
const { join } = require('node:path');
const vm = require('node:vm');

const keys = 'suspend stack redirect resume fault provider revoke translator owner original'.split(' ');
const trace = (diagnostic = null) => ({ diagnostic, events: keys.map(key => ({
  key, title: `Check: ${key}`, detail: `Detail: ${key}`, actor: 'Scenario actor',
  operation: `Operation: ${key}`, observation: `Report: <${key}>`,
  evidence: `Evidence: <${key}>`, outcome: key === 'stack' ? 'denied' : 'observed'
})) });

function element() {
  const handlers = new Map();
  return {
    dataset: {}, textContent: '', value: '', hidden: false, disabled: false, children: [],
    addEventListener(type, fn) { handlers.set(type, fn); },
    fire(type = 'click') { return handlers.get(type)(); },
    focus() { this.focused = true; },
    append(child) { this.children.push(child); },
    replaceChildren() { this.children = []; }
  };
}

function load() {
  const path = join(__dirname, 'privacy.html');
  assert.ok(existsSync(path), 'Privacy walkthrough page is missing');
  const html = readFileSync(path, 'utf8');
  const markup = html.split('<script>')[0];
  const nodes = new Map(Array.from(markup.matchAll(/<[^>]+\bid="([^"]+)"[^>]*>/g), ([tag, id]) => {
    const value = tag.match(/\bvalue="([^"]+)"/)?.[1] ?? '';
    return [id, { ...element(), value, defaultValue: value, hidden: /\shidden(?=[\s>])/.test(tag) }];
  }));
  const get = id => nodes.get(id);
  const requests = [];
  vm.runInNewContext(html.match(/<script>([\s\S]*?)<\/script>/)[1], {
    document: { getElementById: get, createElement: element },
    fetch: (url, init) => new Promise(resolve => requests.push({
      url, init, resolve: data => resolve({ ok: true, json: async () => data }), reject: () => resolve({ ok: false })
    }))
  }, { filename: path });
  return { get, requests };
}

const settled = () => new Promise(setImmediate);

function assertRequest(request, sample, decision) {
  assert.equal(request.url, '/api');
  assert.equal(request.init.method, 'POST');
  assert.equal(request.init.mode, 'same-origin');
  assert.equal(request.init.cache, 'no-store');
  assert.equal(request.init.redirect, 'error');
  assert.equal(request.init.headers['Content-Type'], 'application/json');
  assert.equal(request.init.headers['X-C1'], '1');
  assert.deepEqual(JSON.parse(request.init.body), { action: 'privacy', options: { sample, decision } });
}

test('starts a private run and pauses at the recorded stack check', async () => {
  const { get, requests } = load();
  assert.equal(requests.length, 1);
  assertRequest(requests[0], 37, 'keep');
  requests[0].resolve(trace());
  await settled();
  for (const [id, value] of Object.entries({
    title: 'Check: stack', detail: 'Detail: stack', actor: 'Scenario actor', operation: 'Operation: stack',
    observation: 'Report: <stack>', evidence: 'Evidence: <stack>', outcome: 'denied'
  })) assert.equal(get(id).textContent, value);
  assert.equal(get('trace').hidden, false);
  assert.equal(get('frames').hidden, false);
  assert.equal(get('sessions').hidden, true);
  assert.equal(get('diagnostic').hidden, true);
});

test('navigates every named check and replays the same recording from its beginning', async () => {
  const { get, requests } = load();
  requests[0].resolve(trace());
  await settled();
  assert.equal(get('check').value, 'stack');
  assert.deepEqual(get('check').children.map(option => option.textContent), keys.map(key => `Check: ${key}`));
  get('previous').fire();
  assert.equal(get('check').value, 'suspend');
  assert.equal(get('previous').disabled, true);
  get('next').fire();
  assert.equal(get('check').value, 'stack');
  for (const key of keys) {
    get('check').value = key;
    get('check').fire('change');
    assert.equal(get('title').textContent, `Check: ${key}`);
  }
  assert.equal(get('next').disabled, true);
  get('replay').fire();
  assert.equal(get('check').value, 'suspend');
  assert.equal(requests.length, 1);
});

test('owner choices start fresh runs; diagnostic zero is displayed only at owner and original', async () => {
  const { get, requests } = load();
  requests[0].resolve(trace());
  await settled();
  get('sample').value = '0';
  get('inspect').fire();
  assertRequest(requests[1], 0, 'inspect');
  assert.equal(get('trace').hidden, true);
  requests[1].resolve(trace(0));
  await settled();
  assert.equal(get('check').value, 'owner');
  assert.equal(get('title').focused, true);
  assert.equal(get('frames').hidden, true);
  assert.equal(get('sessions').hidden, false);
  assert.equal(get('copy-state').textContent, 'Separate memory');
  assert.equal(get('diagnostic').hidden, false);
  assert.match(get('diagnostic').textContent, /\b0$/);
  get('next').fire();
  assert.equal(get('check').value, 'original');
  assert.equal(get('diagnostic').hidden, false);
  get('replay').fire();
  assert.equal(get('diagnostic').hidden, true);
  assert.equal(get('diagnostic').textContent, '');
  assert.equal(get('copy-state').textContent, '');
  get('keep').fire();
  assertRequest(requests[2], 0, 'keep');
  requests[2].resolve(trace());
  await settled();
  assert.equal(get('check').value, 'owner');
  assert.equal(get('copy-state').textContent, 'Not launched');
  assert.equal(get('diagnostic').hidden, true);
  get('next').fire();
  assert.equal(get('diagnostic').hidden, true);
});

test('rejects invalid sample edits without disturbing playback and accepts the maximum u32', async () => {
  const { get, requests } = load();
  requests[0].resolve(trace());
  await settled();
  for (const invalid of ['', ' ', '-1', '1.5', '1e2', '0xff', '4294967296']) {
    get('sample').value = invalid;
    get('inspect').fire();
    assert.match(get('sample-error').textContent, /0.*4,294,967,295/);
  }
  assert.equal(requests.length, 1);
  assert.equal(get('check').value, 'stack');
  assert.match(get('status').textContent, /Check 2 of 10/);
  get('sample').value = '4294967295';
  get('inspect').fire();
  assertRequest(requests[1], 4294967295, 'inspect');
  assert.equal(get('sample-error').textContent, '');
});

test('failed or incomplete reruns do not show stale or fabricated evidence', async () => {
  const { get, requests } = load();
  requests[0].resolve(trace());
  await settled();
  get('inspect').fire();
  get('keep').fire();
  assert.equal(requests.length, 2);
  requests[1].reject();
  await settled();
  assert.match(get('status').textContent, /could not load/i);
  assert.equal(get('trace').hidden, true);
  assert.equal(get('playback').hidden, true);
  get('keep').fire();
  requests[2].resolve({ events: [], diagnostic: null });
  await settled();
  assert.match(get('status').textContent, /could not load/i);
  assert.equal(get('trace').hidden, true);
  assert.equal(get('playback').hidden, true);
});

test('both Lab entry pages link to the separate privacy route', () => {
  for (const file of ['boot.html', 'index.html']) {
    assert.ok(/<a\b[^>]*\bhref="\/privacy"/.test(readFileSync(join(__dirname, file), 'utf8')), `missing /privacy link in ${file}`);
  }
});
