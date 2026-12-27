//! Small independent test interpreter for the emitted control/stack subset.
//! It deliberately does not read Wasm debug metadata.

use c1_isa::Image;

/// Execute the `run` export directly from C1 words and return its ordered result slots.
pub fn run(image: &Image, args: &[u64]) -> Vec<u64> {
    assert!(
        image
            .words
            .iter()
            .all(|w| c1_isa::validate_word(*w, image.required))
    );
    let mut stack = args.to_vec();
    let mut fp = 0;
    let mut pc = image.functions[image.exports["run"]].entry as usize / 4;
    let mut calls = Vec::new();
    let mut globals = image.globals.clone();
    let mut memories: Vec<Vec<u8>> = image
        .memories
        .iter()
        .map(|m| {
            let mut data = vec![0; m.min as usize * 65536];
            for (at, bytes) in &m.data {
                data[*at as usize..*at as usize + bytes.len()].copy_from_slice(bytes);
            }
            data
        })
        .collect();
    for _ in 0..100_000 {
        let w = image.words[pc];
        let op = w >> 24;
        let n = (w & 0xffffff) as usize;
        let signed = ((w << 8) as i32 >> 8) as i64;
        let record_address = (((pc as i64 * 4) & !7) + signed * 8) as u64;
        let record = |delta: u64| image.records[&(record_address + delta)];
        pc += 1;
        match op {
            1 | 0x57 => {}
            2 => stack.truncate(stack.len() - n),
            3 => {
                let c = stack.pop().unwrap();
                let b = stack.pop().unwrap();
                let a = stack.pop().unwrap();
                stack.push(if c != 0 { a } else { b });
            }
            4 => stack.push(signed as u32 as u64),
            5 => stack.push(signed as u64),
            6 => {
                pc -= 1;
                let w = image.words[pc];
                let d = ((w << 8) as i32 >> 8) as i64;
                stack.push(image.records[&((((pc as i64 * 4) & !7) + d * 8) as u64)]);
                pc += 1;
            }
            8 => {
                let sel = (w >> 16) & 255;
                let b = stack.pop().unwrap() as u32;
                if sel == 0x45 {
                    stack.push((b == 0) as u64);
                    continue;
                }
                let a = stack.pop().unwrap() as u32;
                stack.push(match sel {
                    0x46 => (a == b) as u32,
                    0x47 => (a != b) as u32,
                    0x49 => (a < b) as u32,
                    0x6a => a.wrapping_add(b),
                    0x6b => a.wrapping_sub(b),
                    0x6c => a.wrapping_mul(b),
                    0x74 => a.wrapping_shl(b),
                    _ => panic!("numeric {sel:x}"),
                } as u64);
            }
            0x10..=0x12 => {
                let taken = match op {
                    0x10 => true,
                    0x11 => stack.pop().unwrap() == 0,
                    _ => stack.pop().unwrap() != 0,
                };
                if taken {
                    pc = (pc as i64 - 1 + signed) as usize;
                }
            }
            0x16 | 0x17 => {
                let values = if op == 0x16 {
                    stack[stack.len() - n..].to_vec()
                } else {
                    stack[fp..fp + n].to_vec()
                };
                stack.truncate(fp);
                stack.extend(values);
                if let Some((return_pc, old_fp)) = calls.pop() {
                    pc = return_pc;
                    fp = old_fp;
                } else {
                    return stack;
                }
            }
            0x18 => {
                calls.push((pc, fp));
                fp = stack.len() - image.functions[n].sig.params.len();
                pc = image.functions[n].entry as usize / 4;
            }
            0x5a => {
                stack.truncate(fp + image.functions[n].sig.params.len());
                pc = image.functions[n].entry as usize / 4;
            }
            0x20 => stack.push(stack[fp + n]),
            0x21 => {
                let v = stack.pop().unwrap();
                stack[fp + n] = v;
            }
            0x22 => stack[fp + n] = *stack.last().unwrap(),
            0x24 => stack.push(globals[(n & 0x7fffff) / 8]),
            0x25 => globals[(n & 0x7fffff) / 8] = stack.pop().unwrap(),
            0x2b => stack.push(memories[n].len() as u64 / 65536),
            0x40 => {
                let address = stack.pop().unwrap() as usize + (n & 65535);
                let memory = &memories[n >> 16];
                stack.push(
                    u32::from_le_bytes(memory[address..address + 4].try_into().unwrap()) as u64,
                );
            }
            0x4e => {
                let value = stack.pop().unwrap() as u32;
                let address = stack.pop().unwrap() as usize + (n & 65535);
                memories[n >> 16][address..address + 4].copy_from_slice(&value.to_le_bytes());
            }
            0x2d | 0x2e => {
                let (d, s, n) = if op == 0x2d {
                    (
                        (w >> 14 & 1023) as usize,
                        (w >> 5 & 511) as usize,
                        (w & 31) as usize + 1,
                    )
                } else {
                    let a = record(0);
                    let b = record(8);
                    (
                        (a & ((1 << 34) - 1)) as usize,
                        b as usize,
                        ((a >> 34 & 31) + 1) as usize,
                    )
                };
                let len = stack.len();
                let values = stack[len - s..len - s + n].to_vec();
                stack[len - d..len - d + n].copy_from_slice(&values);
            }
            0x3c => stack.resize(stack.len() + (w & 31) as usize + 1, 0),
            _ => panic!("unsupported test word {w:08x}"),
        }
    }
    panic!("test instruction budget exhausted")
}
