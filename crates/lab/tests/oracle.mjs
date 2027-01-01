import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

const here = path.dirname(fileURLToPath(import.meta.url));
const oraclePath = path.resolve(here, '../src/oracle.mjs');
const oracle = await readFile(oraclePath, 'utf8');
const add = '0061736d0100000001070160027f7f017f03020100070501016600000a09010700200020016a0b';
const signedDivide = add.slice(0, -4) + '6d0b';
const i64 = '0061736d0100000001060160017e017e03020100070501016600000a09010700200042017c0b';
const f32 = '0061736d0100000001060160017d017d03020100070501016600000a0c010a002000430000803f920b';
const f32neg = '0061736d0100000001060160017d017d03020100070501016600000a0701050020008c0b';
const trap = '0061736d0100000001040160000003020100070501016600000a05010300000b';
const multi = '0061736d010000000106016000027f7f03020100070501016600000a08010600410241030b';

function run(input, mode) {
  const cmd = mode === 'file'
    ? ['node', oraclePath]
    : ['node', '--input-type=module', '-e', oracle];
  const result = spawnSync(cmd[0], cmd.slice(1), { input: JSON.stringify(input), encoding: 'utf8' });
  assert.equal(result.status, 0, result.stderr);
  assert.equal(result.stderr, '');
  return JSON.parse(result.stdout);
}

for (const mode of ['file', 'eval']) {
  const division = { wasm:signedDivide, entry:'f', params:['i32','i32'], results:['i32'] };
  assert.deepEqual(run({ ...division, args:['1','0'] }, mode), { trap:0x10 });
  assert.deepEqual(run({ ...division, args:['2147483648','4294967295'] }, mode), { trap:0x11 });
  assert.deepEqual(run({ wasm:add, entry:'f', params:['i32','i32'], results:['i32'], args:['4294967295','2'] }, mode), { values:['1'] });
  assert.deepEqual(run({ wasm:i64, entry:'f', params:['i64'], results:['i64'], args:['18446744073709551615'] }, mode), { values:['0'] });
  assert.deepEqual(run({ wasm:f32, entry:'f', params:['f32'], results:['f32'], args:['1065353216'] }, mode), { values:['1073741824'] });
  assert.deepEqual(run({ wasm:f32neg, entry:'f', params:['f32'], results:['f32'], args:['0'] }, mode), { values:['2147483648'] });
  assert.deepEqual(run({ wasm:trap, entry:'f', params:[], results:[], args:[] }, mode), { trap:2 });
  assert.deepEqual(run({ wasm:multi, entry:'f', params:[], results:['i32','i32'], args:[] }, mode), { values:['2','3'] });
  assert.deepEqual(run({ wasm:add, entry:'f', params:['i32','i32'], results:['i32'], args:['1','2'], appMemoryCount:0 }, mode), { values:['3'], memories:[] });
  assert.deepEqual(run({ wasm:trap, entry:'f', params:[], results:[], args:[], appMemoryCount:0 }, mode), { trap:2, memories:[] });
  assert.match(run({ wasm:add, entry:'f', params:['i32','i32'], results:['i32'], args:['1','2'], appMemoryCount:1 }, mode).error, /unobservable/);
}

assert.deepEqual(run({ wasm:add, entry:'f', params:['i32','i32'], results:['i32'], args:['1','2'] }, 'eval'), { values:['3'] });
console.log('oracle: Node path and --input-type=module -e checks passed');
