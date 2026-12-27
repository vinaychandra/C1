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
const turn = () => new Promise(resolve => setTimeout(resolve, 30));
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
if (compact) return '390px: single-column layout, no horizontal page overflow';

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
$('source').value += '\\n// edited';
$('source').dispatchEvent(new Event('input'));
assert(!document.querySelector('.current') && $('run').disabled, 'edits invalidate disassembly and execution');
$('examples').value = 'watMemory';
$('examples').dispatchEvent(new Event('change'));
assert($('language').value === 'wat' && $('args').value === '42' && $('source').value.includes('i32.store'), 'WAT example selector');
assert(errors.length === 0, 'uncaught browser errors: ' + errors.join('; '));
return '1280px: pane layout, focus and scroll sync, breakpoints, requests, inspectors, invalidation and literal text';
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
                self.index += 1
                DispatchQueue.main.async { self.next() }
            case .failure(let error):
                fputs("WebKit check failed: \(error)\n", stderr)
                exit(1)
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
    DispatchQueue.main.asyncAfter(deadline: .now() + 25) {
        fputs("WebKit checks timed out\n", stderr)
        exit(1)
    }
    runner.next()
    withExtendedLifetime(runner) { app.run() }
}
