// Independent batched engine: consumes only Wasm bytes and invocation inputs,
// never translator output, native results, or Rust-calculated expectations.
import { readFileSync } from 'node:fs';

const causes = new Map([
  ['integer divide by zero', 0x10], ['divide by zero', 0x10], ['remainder by zero', 0x10],
  ['integer overflow', 0x11], ['divide result unrepresentable', 0x11],
  ['invalid conversion to integer', 0x12], ['float unrepresentable in integer range', 0x12],
  ['out of bounds memory access', 0x20], ['memory access out of bounds', 0x20],
]);
const batches = JSON.parse(readFileSync(0, 'utf8'));
const observed = [];
for (const { wasm, calls } of batches) {
  const module = new WebAssembly.Module(Buffer.from(wasm, 'hex'));
  const results = [];
  for (const { entry, width, args, memory } of calls) {
    const { exports } = new WebAssembly.Instance(module);
    let outcome;
    try {
      const value = exports[entry](...args.map(x => width === 64 ? BigInt(x) : Number(BigInt.asIntN(32, BigInt(x)))));
      const values = Array.isArray(value) ? value : [value];
      outcome = { values: values.map(x => BigInt.asUintN(width, BigInt(x)).toString()) };
    } catch (error) {
      const trap = causes.get(error.message.toLowerCase());
      // Unknown engine diagnostics and validation errors fail closed, not as matching traps.
      if (!(error instanceof WebAssembly.RuntimeError) || trap === undefined) throw error;
      outcome = { trap };
    }
    if (memory) {
      const bytes = Buffer.alloc(65536);
      for (let i = 0; i < bytes.length; i++) bytes[i] = exports.peek(i);
      outcome.memory = bytes.toString('hex');
    }
    results.push(outcome);
  }
  observed.push(results);
}
process.stdout.write(JSON.stringify(observed));
