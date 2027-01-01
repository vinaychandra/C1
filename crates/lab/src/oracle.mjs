const TYPES = new Set(['i32', 'i64', 'f32', 'f64']);
const memory = new ArrayBuffer(8);
const view = new DataView(memory);

function fail(message) {
  process.stdout.write(JSON.stringify({ error: message }));
}

function rawBits(value, type) {
  if (typeof value !== 'string' || !/^(0|[1-9][0-9]*)$/.test(value)) {
    throw new Error('args must be unsigned decimal raw bit strings');
  }
  const bits = BigInt(value);
  const width = type === 'i32' || type === 'f32' ? 32n : 64n;
  if (bits >= (1n << width)) throw new Error(`argument out of range for ${type}`);
  return bits;
}

function toValue(bits, type) {
  if (type === 'i32') return Number(BigInt.asIntN(32, bits));
  if (type === 'i64') return BigInt.asIntN(64, bits);
  if (type === 'f32') {
    view.setUint32(0, Number(bits), true);
    return view.getFloat32(0, true);
  }
  view.setBigUint64(0, bits, true);
  return view.getFloat64(0, true);
}

function fromValue(value, type) {
  if (type === 'i32') return String(value >>> 0);
  if (type === 'i64') return BigInt.asUintN(64, value).toString();
  if (type === 'f32') {
    view.setFloat32(0, value, true);
    return String(view.getUint32(0, true));
  }
  view.setFloat64(0, value, true);
  return view.getBigUint64(0, true).toString();
}

// JS exposes no portable trap code. Don't guess when V8 combines two causes.
const causes = new Map([
  ['unreachable', 0x02],
  ['integer divide by zero', 0x10], ['divide by zero', 0x10], ['remainder by zero', 0x10],
  ['integer overflow', 0x11], ['divide result unrepresentable', 0x11],
  ['invalid conversion to integer', 0x12], ['float unrepresentable in integer range', 0x12],
  ['out of bounds memory access', 0x20], ['memory access out of bounds', 0x20],
  ['unaligned access', 0x23],
  ['out of bounds table access', 0x40], ['table index is out of bounds', 0x40],
  ['null function', 0x41], ['null reference', 0x41],
  ['indirect call type mismatch', 0x42],
]);

async function main() {
  let input;
  let instance;
  // App mode adds complete memory evidence without changing the normal protocol.
  function reply(outcome) {
    if (input?.appMemoryCount !== undefined) {
      const memories = Object.values(instance.exports).filter(value => value instanceof WebAssembly.Memory);
      outcome.memories = memories.map(memory => {
        if (memory.buffer.byteLength > 131072) throw new Error('app memory exceeds two pages');
        return Buffer.from(memory.buffer).toString('hex');
      });
    }
    process.stdout.write(JSON.stringify(outcome));
  }
  try {
    input = JSON.parse(await new Promise((resolve, reject) => {
      let text = '';
      process.stdin.setEncoding('utf8');
      process.stdin.on('data', chunk => { text += chunk; });
      process.stdin.on('end', () => resolve(text));
      process.stdin.on('error', reject);
    }));
    if (!input || typeof input !== 'object' || Array.isArray(input)) throw new Error('input must be a JSON object');
    const { wasm, entry, params, results, args } = input;
    if (typeof wasm !== 'string' || wasm.length % 2 || !/^[0-9a-fA-F]+$/.test(wasm)) throw new Error('wasm must be an even-length hex string');
    if (typeof entry !== 'string' || !entry) throw new Error('entry must be a non-empty string');
    for (const [name, list] of [['params', params], ['results', results], ['args', args]]) {
      if (!Array.isArray(list)) throw new Error(`${name} must be an array`);
    }
    if (params.some(type => !TYPES.has(type)) || results.some(type => !TYPES.has(type))) throw new Error('unsupported parameter or result type');
    if (params.length !== args.length) throw new Error('argument count does not match params');

    const module = await WebAssembly.compile(Buffer.from(wasm, 'hex'));
    if (WebAssembly.Module.imports(module).length !== 0) throw new Error('module imports are not supported');
    if (input.appMemoryCount !== undefined) {
      if (![0, 1].includes(input.appMemoryCount)) throw new Error('invalid app memory count');
      const exports = WebAssembly.Module.exports(module).filter(item => item.kind === 'memory');
      if (exports.length !== input.appMemoryCount) throw new Error('app memory is unobservable: require exactly one export for its memory');
    }
    instance = await WebAssembly.instantiate(module, {});
    const fn = instance.exports[entry];
    if (typeof fn !== 'function') throw new Error(`export is not a function: ${entry}`);
    const value = fn(...params.map((type, i) => toValue(rawBits(args[i], type), type)));
    const values = results.length === 0 ? [] : results.length === 1 ? [value] : value;
    reply({ values: results.map((type, i) => fromValue(values[i], type)) });
  } catch (error) {
    if (error instanceof WebAssembly.RuntimeError) {
      if (error.message.toLowerCase() === 'null function or function signature mismatch') {
        fail('This Node runtime cannot distinguish a null table entry from an indirect call signature mismatch.');
        return;
      }
      const trap = causes.get(error.message.toLowerCase());
      if (trap !== undefined) {
        reply({ trap });
        return;
      }
    }
    fail(error instanceof Error ? error.message : String(error));
  }
}

await main();
