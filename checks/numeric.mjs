// Test-only scalar slice: encode a tiny validated (i32,i32)->i32 Wasm
// function, translate its body, compare C1 word execution to WebAssembly.
import assert from 'node:assert/strict';
const ops=[0x6a,0x6b,0x6c,0x6d,0x6e,0x6f,0x70];
const values=[0,1,-1,-2147483648,2147483647,-19,7];
let tests=0;
for (const op of ops) {
  const wasm=Uint8Array.from([0,97,115,109,1,0,0,0,1,7,1,96,2,127,127,1,127,
    3,2,1,0,7,5,1,1,102,0,0,10,9,1,7,0,32,0,32,1,op,11]);
  assert.ok(WebAssembly.validate(wasm));
  const ref=new WebAssembly.Instance(new WebAssembly.Module(wasm)).exports.f;
  for (const ext of [false,true]) {
    const image=translate(wasm.slice(-6),ext);
    assert.equal(image.length,16);
    for (const a of values) for (const b of values) {
      let expected;
      try { expected=ref(a,b)>>>0; } catch (e) {
        if (!(e instanceof WebAssembly.RuntimeError)) throw e;
        expected=b===0?'zero':'overflow';
      }
      assert.equal(execute(image,a,b,ext,op),expected);
      tests++;
    }
  }
}
console.log('D3 subset: native/helper i32 comparisons against Node Wasm:',tests);
function translate(body,ext){
  const op=body[4];
  assert.deepEqual([...body],[32,0,32,1,op,11]);
  assert.ok(ops.includes(op));
  // Fixture-local descriptor indices 0..3 denote in-domain helper calls.
  const work=op>=0x6d&&!ext?0x18000000+op-0x6d:0x08000000+(op<<16);
  const image=Buffer.alloc(16);
  [0x20000000,0x20000001,work,0x16000001].forEach((w,i)=>image.writeUInt32LE(w,4*i));
  return image;
}
function execute(image,a,b,ext,op){
  const inputs=[a>>>0,b>>>0], stack=[];
  for(let pc=0;pc<image.length;pc+=4){
    const w=image.readUInt32LE(pc), code=w>>>24, arg=w&0xffffff;
    if(code===32) stack.push(inputs[arg]);
    else if(code===22){
      assert.equal(stack.length,arg);
      return stack.pop();
    }else{
      const right=stack.pop(),left=stack.pop();
      const helper=code===24, sel=helper?arg+0x6d:arg>>>16;
      assert.equal(sel,op);
      assert.equal(helper,!ext&&op>=0x6d);
      if(!helper) assert.equal(code,8);
      const signed=sel===0x6d||sel===0x6f;
      const x=signed?left|0:left, y=signed?right|0:right;
      if(sel>=0x6d&&!y) return 'zero';
      if(sel===0x6d&&x===-2147483648&&y===-1) return 'overflow';
      // Model helper semantics with exact integer arithmetic, not a helper binary.
      let result;
      if(helper) result=Number(sel<0x6f?BigInt(x)/BigInt(y):BigInt(x)%BigInt(y));
      else result=[()=>x+y,()=>x-y,()=>Math.imul(x,y),()=>Math.trunc(x/y),
                   ()=>Math.floor(x/y),()=>x%y,()=>x%y][sel-0x6a]();
      stack.push(result>>>0);
    }
  }
  throw Error('missing return');
}
