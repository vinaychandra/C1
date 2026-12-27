// macOS browser checks: swift web/browser.test.swift (real WebKit, mocked /api).
import Cocoa
import WebKit

let harness = """
window.errors = [];
window.calls = [];
window.replies = [];
addEventListener('error', e => errors.push(e.message));
addEventListener('unhandledrejection', e => errors.push(String(e.reason)));
window.fetch = async (url, config) => {
    calls.push({ url, header: config.headers['X-C1'], payload: JSON.parse(config.body) });
    const data = replies.shift();
    if (!data) throw new Error('Unexpected request: ' + config.body);
    return new Response(JSON.stringify(data), { headers: { 'Content-Type': 'application/json' } });
};
"""

let checks = """
const $ = id => document.getElementById(id);
const assert = (condition, label) => { if (!condition) throw new Error(label); };
// Yield to WebKit without relying on timers throttled in an offscreen WebView.
const turn = () => new Promise(resolve => {
    const channel = new MessageChannel();
    channel.port1.onmessage = () => { channel.port1.close(); channel.port2.close(); resolve(); };
    channel.port2.postMessage(null);
});
const compact = matchMedia('(max-width: 740px)').matches;
const rects = [...document.querySelectorAll('.pane')].map(e => e.getBoundingClientRect());
const aligned = rects[0].top === rects[1].top && rects[1].top === rects[2].top;
assert(aligned === !compact, 'pane layout');
assert(document.documentElement.scrollWidth === innerWidth, 'page must not overflow horizontally');
for (const kind of ['source', 'wasm', 'isa']) {
    const pane = $(kind + '-heading').closest('.pane');
    const steps = [...pane.querySelectorAll('[data-step]')];
    assert(steps.map(b => b.dataset.step).join() === [kind, kind + '_over', kind + '_out'].join(), kind + ' step modes');
    assert(steps.every(b => b.scrollWidth <= b.clientWidth && b.textContent.includes('Step')), kind + ' labels fit');
}
assert($('inject') && $('timer') && $('back'), 'visible interrupt and history controls');
assert(!$('inject').closest('details'), 'IRQ controls are not hidden in a disclosure');
assert($('system')?.tagName === 'SELECT' && !$('system').closest('details'), 'system preset is a visible selector');
assert([...$('system').options].map(option => option.value).join(',') === ',dispatch,domain,denied,authority,lifecycle,probe' && $('system').value === '', 'closed set of presets, off by default');

const injection = '<img id="not-an-image" src="x">';
const wasm = Array.from({ length: 80 }, (_, i) => ({ function: 0, offset: i + 30, text: injection, line: i + 1 }));
const isa = wasm.map((_, i) => ({ pc: 4 * i, op: i, text: 'TEST', word: '12345678' }));
const state = { pc: 200, op: 50, line: 51, sp: 8, fp: 0, csp: 0, depth: 0, function: 0, steps: 0,
    stack: ['00000000000000aa'], stackBase: 256, globals: ['00000000000000bb'], memory: injection,
    results: null, fault: null, stop: 'ready', revision: 'a', edited: false, memorySizes: [65536, 0], globalCount: 1 };
$('source').value = Array.from({ length: 80 }, () => '// source').join('\\n');
$('source').dispatchEvent(new Event('input'));
$('source').focus();
wasm[50].doc = 0;
isa[50].doc = 0;
replies.push({ id: 'fixture', wasm, isa, functions: [{ name: 'run' }], exports: { run: 0 }, state,
    docs: [{ summary: 'Example instruction', stack: 'a b → c', note: injection }] });
$('build').requestSubmit();
await turn();
assert(calls[0].url === '/api' && calls[0].header === '1' && calls[0].payload.args[0] === '8', 'compile request');
assert(!Object.hasOwn(calls[0].payload, 'system'), 'off omits the system field');
assert(JSON.stringify(calls[0].payload.config) === JSON.stringify({ features: 14, operandBytes: 1048576, controlBytes: 24576, memoryPages: 1024, timer: 64 }), 'explicit default machine configuration');
assert($('status').textContent === 'Ready', 'ready status');
assert(document.activeElement === $('source'), 'editor focus survives response');
assert(document.querySelectorAll('.current').length === 4, 'Rust/gutter, Wasm and C1 all highlight');
for (const id of ['source', 'wasm-scroll', 'isa-scroll']) assert($(id).scrollTop > 0, id + ' followed instruction');
const sourceRow = document.querySelector('.source-row.current').getBoundingClientRect();
const gutterRow = document.querySelector('.gutter-btn.current').getBoundingClientRect();
assert(Math.abs(sourceRow.top - gutterRow.top) < 1, 'source/gutter vertical synchronization');
assert($('wasm-code').textContent.includes(injection) && !$('not-an-image'), 'disassembly inserted as text');
assert(document.querySelector('[data-step="source_out"]').disabled, 'no caller at root');
for (const kind of ['wasm', 'isa']) {
    const row = document.querySelector('#' + kind + '-code .current');
    row.focus({ preventScroll: true });
    await turn();
    const tip = $('hint');
    assert(!tip.hidden && tip.textContent.includes('Example instruction') && tip.textContent.includes('a b → c'),
        kind + ' keyboard docs: ' + [tip.hidden, tip.textContent, errors]);
    assert(!$("not-an-image") && tip.textContent.includes(injection), 'help uses text');
    assert(document.querySelectorAll('.related').length >= 3, 'hover links source, Wasm and C1');
    document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }));
    assert(tip.hidden && !document.querySelector('.related') && row.classList.contains('current'), 'escape clears hover only');
}
document.querySelector('.gutter-btn.current').click();
assert(document.querySelectorAll('button[data-pc="200"][aria-pressed="true"]').length === 3, 'breakpoints synchronize');
assert($('reg-pc').textContent === '0xc8' && $('details').textContent.includes('aa'), 'register/stack values');
assert($('details').querySelector('dt').textContent === '0x0800', 'stack preview retains its absolute byte address');
$('details').querySelector('[data-slot]').click();
assert($('edit-dialog')?.open && $('edit-value').value.includes('aa'), 'open exact stack value');
$('edit-value').value = '42';
replies.push({ ...state, revision: 'b', edited: true, stack: ['0x000000000000002A'] });
$('edit-form').requestSubmit();
await turn();
const write = calls.at(-1).payload;
assert(write.action === 'edit' && write.target === 'stack' && write.index === 256 && write.revision === 'a', 'absolute edit request');
assert($('details').textContent.includes('002A') && $('verify').disabled && !$('edit-dialog').open, 'edited view');
replies.push(state);
$('reset').click();
await turn();
assert(!$('verify').disabled && $('details').textContent.includes('aa'), 'reset removes edits');
document.querySelector('[data-inspect="globals"]').click();
assert($('details').textContent.includes('bb'), 'globals');
document.querySelector('[data-inspect="memory"]').click();
assert($('details').textContent === injection && !$('not-an-image'), 'memory preview uses text');
replies.push({ values: [] });
$('bank').value = '1';
$('bank').dispatchEvent(new Event('change'));
await turn();
assert(calls.at(-1).payload.index === 1 && $('details').textContent.includes('no addressable bytes'), 'empty bank clears previous data');
assert(!$('bank').hidden && !$('details').querySelector('.byte'), 'can leave empty bank');
replies.push({ ...state, stop: 'fault', fault: injection });
document.querySelector('[data-step="isa"]').click();
await turn();
assert(calls.at(-1).payload.mode === 'isa' && calls.at(-1).payload.breakpoints[0] === 200, 'step request');
assert($('details').textContent.includes(injection) && !$('not-an-image'), 'fault inspector');
replies.push({ status: 'match', detail: injection });
$('verify').click();
await turn();
assert($('details').textContent === 'match' + injection && !$('not-an-image'), 'verification inspector');
replies.push(state);
$('reset').click();
await turn();
assert($('details').textContent.includes('aa'), 'reset from verification returns to stack');
const machine = { active: 'worker', ie: true, ia: false, source: null, pending: [2], timer: 64,
    ticks: 5, nextTimer: 64, accepted: 1, returned: 1, irqSteps: 4, back: true,
    features: 14, operandBytes: 1048576, controlBytes: 24576, memoryPages: 1024,
    frames: [{ pc: 44, fp: 0, function: 0 }],
    irq: { pc: 4, sp: 8, fp: 0, csp: 0, depth: 0, stack: ['0000000000000002'], frames: [],
        code: [{ pc: 0, word: 'E0330006', text: 'device.write32' }, { pc: 4, word: 'E0310002', text: 'irq.return', help: { summary: 'Resume the interrupted worker.' } }] },
    events: [{ tick: 5, kind: 'irq.return', source: 2, pc: 200 }],
    hot: [{ pc: 200, count: 9 }], pages: [{ index: 0, page: 0, rights: 3 }] };
replies.push({ ...state, depth: 1, csp: 24, machine });
$('reset').click();
await turn();
assert(!$('inject').disabled && !$('back').disabled, 'machine controls enabled');
assert($('machine-status').textContent.includes('64'), 'timer status visible');
assert($('worker-frames').textContent.includes('return 0x2c') && $('worker-frames').textContent.includes('24576'), 'protected caller frame and control limit');
assert($('details').textContent.includes('Operand') && $('details').textContent.includes('1048576'), 'worker operand stack and limit distinct from call records');
const irqState = { ...state, revision: 'irq', stop: 'interrupt', machine: { ...machine, active: 'irq', ia: true, source: 2, accepted: 2 } };
replies.push(irqState);
$('irq-source').value = '2';
$('inject').click();
await turn();
assert(calls.at(-1).payload.command === 'inject' && calls.at(-1).payload.value === 2, 'inject command and source');
assert($('isa-code').textContent.includes('irq.return') && !$('isa-code').textContent.includes('TEST'), 'live handler C1 not worker listing');
assert($('isa-heading').textContent.includes('IRQ'), 'handler identity is visible even when pane notes collapse');
assert($('isa-code').querySelector('.current').textContent.includes('irq.return'), 'handler PC uses byte address');
assert(!$('isa-code').querySelector('button[data-pc]'), 'handler does not create worker breakpoints');
assert($('context-note').textContent.includes('suspended') && $('reg-pc').textContent === '0xc8', 'worker remains separately visible');
assert(!$('details').classList.contains('editable') && $('fault-next').disabled && $('page-apply').disabled, 'handler disables edits and faults');
assert($('irq-stacks').textContent.includes('0000000000000002'), 'independent handler stack');
assert($('worker-frames').textContent.includes('00000000000000aa'), 'suspended operands remain beside handler stack');
assert(!document.querySelector('[data-step="isa_out"]').disabled && document.querySelector('[data-step="wasm_out"]').disabled, 'IRQ can return even when worker has no caller');
$('isa-code').querySelector('.current').focus({ preventScroll: true });
await turn();
assert(!$('hint').hidden && $('hint').textContent.includes('IRQ') && !$('hint').textContent.includes('Example instruction'), 'IRQ-specific keyboard help without fake Wasm mapping');
assert($('hint').textContent.includes('Resume the interrupted worker.'), 'handler instruction help');
document.querySelector('#wasm-code [data-index="1"]').focus({ preventScroll: true });
await turn();
assert(!$('isa-code').querySelector('.related'), 'worker Wasm cannot cross-link to an IRQ PC with the same number');
replies.push({ ...irqState, revision: 'timer', machine: { ...irqState.machine, timer: 0 } });
$('timer').value = '0';
$('timer-form').requestSubmit();
await turn();
assert(calls.at(-1).payload.command === 'timer' && calls.at(-1).payload.value === 0, 'timer may change during IRQ');
replies.push({ ...state, machine });
$('back').click();
await turn();
assert(calls.at(-1).payload.command === 'back' && $('isa-code').textContent.includes('TEST'), 'step back restores worker listing');
assert($('timeline').textContent.includes('irq.return') && $('hotspots').textContent.includes('9'), 'events and hotspots');
document.querySelector('[data-inspect="memory"]').click();
replies.push({ values: ['41', '3C', '00', 'FF', '7E'] });
$('address').value = '0x100';
$('browse').requestSubmit();
await turn();
assert($('details').textContent.includes('00000100') && $('details').textContent.includes('41 3C 00 FF 7E'), 'raw hex memory with absolute addresses');
assert($('details').querySelector('.ascii').textContent === 'A<..~', 'ASCII printable range with nonprintable dots');
const byte = $('details').querySelector('.byte');
byte.focus({ preventScroll: true });
byte.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }));
assert(document.activeElement.dataset.offset === '257', 'memory arrow key navigation retained');
replies.push({ ...state, machine });
$('reset').click();
await turn();
document.querySelector('.fault-tools').open = true;
$('page-bank').value = '1'; $('page-bank').dispatchEvent(new Event('change'));
assert($('page-apply').disabled, 'empty memory cannot change page rights');
$('page-bank').value = '0'; $('page-bank').dispatchEvent(new Event('change'));
assert(!$('page-apply').disabled, 'leaving an empty bank restores page controls');
replies.push({ ...state, revision: 'page', edited: true, machine: { ...machine, pages: [{ index: 0, page: 0, rights: 1 }] } });
$('page-bank').value = '0'; $('page-number').value = '0'; $('page-rights').value = '1';
$('page-form').requestSubmit();
await turn();
assert(JSON.stringify(calls.at(-1).payload) === JSON.stringify({ action: 'control', id: 'fixture', revision: 'a', command: 'page', index: 0, offset: 0, value: 1 }), 'page rights use page index, not byte address');
assert($('page-state').textContent.includes('read-only') && $('verify').disabled, 'page controls report actual rights and disable verify');
replies.push({ ...state, revision: 'fault', edited: true, machine });
$('fault-next').click();
await turn();
assert(calls.at(-1).payload.command === 'fault' && calls.at(-1).payload.value === 1, 'one-shot fetch failure control');
replies.push({ ...state, stop: 'fault', fault: 'fetch failed', machine });
document.querySelector('[data-step="isa"]').click();
await turn();
assert($('inject').disabled && $('timer-apply').disabled && !$('back').disabled, 'terminal only allows back or reset among machine controls');
replies.push({ ...state, sp: 2056, fp: 2048, machine });
$('back').click();
await turn();
assert($('details').querySelector('.frame-start')?.dataset.slot === '256', 'back from fault exposes operand frame marker at absolute FP');
assert($('comparison-scope')?.textContent.includes('without interrupts or injected faults'), 'comparison scope is visible, not an equivalence claim');
assert(document.documentElement.scrollWidth === innerWidth, 'machine view must not overflow horizontally');
$('source').value += '\\n// edited';
$('source').dispatchEvent(new Event('input'));
assert(!document.querySelector('.current') && $('run').disabled, 'edits invalidate disassembly and execution');
$('examples').value = 'watMemory';
$('examples').dispatchEvent(new Event('change'));
assert($('language').value === 'wat' && $('args').value === '42' && $('source').value.includes('i32.store'), 'WAT example selector');
document.querySelector('#config-panel').open = true;
$('feature-fp').checked = false;
$('operand-bytes').value = '4096';
$('timer').value = '0';
replies.push({ id: 'fixture2', wasm, isa, functions: [{ name: 'run' }], exports: { run: 0 }, state,
    docs: [{ summary: 'Example instruction' }] });
$('build').requestSubmit();
await turn();
assert(calls.at(-1).payload.config.features === 10 && calls.at(-1).payload.config.operandBytes === 4096 && calls.at(-1).payload.config.timer === 0, 'custom config reaches compile');
const choose = (id, value) => {
    $(id).value = value;
    $(id).dispatchEvent(new Event('change'));
};
choose('examples', 'watInterrupt');
assert($('timer').value === '4' && $('system').value === 'dispatch' && $('run-irq').disabled, 'interrupt lesson primes the timer but waits for Compile');
choose('examples', 'watAuthority');
assert($('timer').value === '0', 'leaving the interrupt lesson restores the previous timer');
assert($('system').value === 'authority' && $('source').value.includes('auth_grant'), 'grant lesson supplies a peer');
choose('examples', 'watLifecycle');
assert($('system').value === 'lifecycle' && $('args').value === '$target, $context', 'lifecycle lesson uses scoped handles');
choose('examples', 'rustDomain');
assert($('language').value === 'rust' && $('system').value === 'domain' && $('args').value === '$launch', 'Rust domain example opts in visibly');
assert($('source').value.includes('wasm_import_module = "c1"') && $('source').value.includes('fn domain_create(launch: u64) -> u64'), 'Rust uses the compact import');
choose('examples', 'watDomainDenied');
assert($('language').value === 'wat' && $('system').value === 'denied' && $('args').value === '$launch', 'WAT denial example opts in visibly');
assert($('source').value.includes('(import "c1" "domain_create_checked"') && $('source').value.includes('(result i64 i32)'), 'WAT exposes the checked import and both results');
const launch = '18446744073709551615', domain = '18446744073709551614';
const compileSystem = async profile => {
    const ready = { ...state, system: { profile, launch, domain: null } };
    replies.push({ id: profile, wasm, isa, functions: [{ name: 'run' }], docs: [{ summary: 'Example instruction' }], state: ready });
    $('build').requestSubmit();
    await turn();
    const { system, args } = calls.at(-1).payload;
    assert(system === profile && args.join() === '$launch', 'selected preset and literal launch token reach compile');
    return ready;
};
const denied = await compileSystem('denied');
const deniedCalls = calls.length;
assert($('system-status') && !$('system-status').hidden && $('system-status').textContent.includes('denied') && $('system-status').textContent.includes(launch) && $('system-status').textContent.includes('not created'), 'denied policy, exact launch and no child visible');
assert($('verify').disabled && !$('system-verify').hidden && $('system-verify').textContent.includes('system imports'), 'Verify explains unsupported system imports');
$('verify').click();
assert(calls.length === deniedCalls, 'disabled Verify sends no request');
replies.push({ ...denied, stop: 'done', results: ['0', '1'] });
$('run').click();
await turn();
assert($('system-status').textContent.includes('not created'), 'refusal does not display a child');
choose('system', 'domain');
assert($('run').disabled && $('system-status').hidden, 'changing preset invalidates the active session');
const permitted = await compileSystem('domain');
replies.push({ ...permitted, stop: 'done', results: [domain, '0'], system: { ...permitted.system, domain } });
$('run').click();
await turn();
assert($('system-status').textContent.includes('create only') && $('system-status').textContent.includes(domain) && $('system-status').textContent.includes('suspended'), 'successful run shows the exact suspended child');
assert(document.documentElement.scrollWidth === innerWidth, 'system controls and exact handles do not overflow');
replies.push(permitted);
$('reset').click();
await turn();
assert($('system-status').textContent.includes('not created') && !$('system-status').textContent.includes(domain) && $('verify').disabled, 'Reset refreshes child state and keeps Verify disabled');
choose('language', 'rust');
assert($('system').value === 'domain' && $('args').value === '$launch', 'switching language restores the same draft and preset');
choose('examples', 'watPrivateMemory');
const parent = await compileSystem('dispatch');
replies.push({ ...parent, stop: 'done', results: ['7'], system: { ...parent.system, domain,
    childState: 'terminated', active: 'parent', childResult: '42' } });
$('run').click();
await turn();
assert(!$('child-result').hidden && $('child-result').textContent.includes('42') && $('details').textContent.includes('Parent result'), 'child observation stays separate from the parent return');
choose('examples', 'rustLoop');
assert($('child-result').hidden, 'changing lessons clears the child result');
assert($('system').value === '' && $('args').value === '8', 'ordinary example resets authority and args');
choose('examples', 'watMemory');
// Leave the mocked machine visible for optional local layout snapshots.
replies.push({ id: 'ordinary', wasm, isa, functions: [{ name: 'run' }], docs: [{ summary: 'Example instruction' }],
    state: { ...state, sp: 2056, fp: 2048, depth: 1, csp: 24, machine } });
$('build').requestSubmit();
await turn();
assert(!Object.hasOwn(calls.at(-1).payload, 'system') && !$('verify').disabled && $('system-status').hidden && $('system-verify').hidden, 'ordinary recompile clears active system state and restores Verify');
assert(errors.length === 0, 'uncaught browser errors: ' + errors.join('; '));
$('config-panel').open = false;
document.querySelector('.fault-tools').open = false;
document.activeElement?.blur();
return innerWidth + 'px: stepping, docs, editing, IRQ listing/stacks, timer, history, hex/ASCII, config, page/fault controls, system presets and authority, no overflow';
"""

let app = NSApplication.shared
let page = URL(fileURLWithPath: FileManager.default.currentDirectoryPath).appendingPathComponent("web/index.html")

@MainActor final class Runner: NSObject, WKNavigationDelegate {
    let config = WKWebViewConfiguration()
    let widths = [1280, 390]
    var index = 0
    var browser: WKWebView?
    func next() {
        if index == widths.count { exit(0) }
        let web = WKWebView(frame: CGRect(x: 0, y: 0, width: widths[index], height: 900), configuration: config)
        browser = web
        web.navigationDelegate = self
        web.loadFileURL(page, allowingReadAccessTo: page.deletingLastPathComponent())
    }
    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        webView.callAsyncJavaScript(checks, arguments: [:], in: nil, in: .page) { result in
            switch result {
            case .success(let value):
                print(value)
                self.finish(webView)
            case .failure(let error):
                fputs("WebKit check failed: \(error)\n", stderr)
                exit(1)
            }
        }
    }
    func finish(_ web: WKWebView) {
        let advance = { self.index += 1; DispatchQueue.main.async { self.next() } }
        guard let directory = ProcessInfo.processInfo.environment["C1_WEB_SCREENSHOTS"] else { advance(); return }
        // Optional fixture screenshots are not live API evidence.
        web.frame.size.height = widths[index] < 740 ? 3600 : 1800
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.2) {
            web.takeSnapshot(with: nil) { image, error in
                guard let data = image?.tiffRepresentation,
                      let bitmap = NSBitmapImageRep(data: data),
                      let png = bitmap.representation(using: .png, properties: [:]) else {
                    fputs("Snapshot failed: \(String(describing: error))\n", stderr); exit(1)
                }
                do {
                    let url = URL(fileURLWithPath: directory).appendingPathComponent("c1-ui-\(self.widths[self.index]).png")
                    try png.write(to: url)
                    print("Fixture screenshot: \(url.path)")
                    advance()
                } catch { fputs("Snapshot write failed: \(error)\n", stderr); exit(1) }
            }
        }
    }
    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        fputs("WebKit navigation failed: \(error)\n", stderr)
        exit(1)
    }
}
MainActor.assumeIsolated {
    let runner = Runner()
    runner.config.userContentController.addUserScript(WKUserScript(source: harness, injectionTime: .atDocumentStart, forMainFrameOnly: true))
    let timeout: Double = ProcessInfo.processInfo.environment["C1_WEB_SCREENSHOTS"] == nil ? 25 : 90
    DispatchQueue.main.asyncAfter(deadline: .now() + timeout) {
        fputs("WebKit checks timed out\n", stderr)
        exit(1)
    }
    runner.next()
    withExtendedLifetime(runner) { app.run() }
}
