//! Seeded comparison of baseline and extension C1 code with an independent Node Wasm engine.
//! Each replay checks exact result bits or a trap cause, and memory cases compare the entire page even on a trap.

use c1_cpu::{Config, Cpu};
use c1_isa::{BULK, DIV, FP, Image};
use c1_translate::translate_with_features;
use serde_json::{Value, json};
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Runs the batch oracle with a ten-second deadline and checks the output size before parsing snapshots.
fn node(batch: Value) -> Value {
    // Files avoid pipe backpressure for whole-memory snapshots. The deadline also
    // kills a regression that accidentally generates a nonterminating Wasm loop.
    let mut stdout = tempfile::tempfile().unwrap();
    let mut stderr = tempfile::tempfile().unwrap();
    let mut child = Command::new("node")
        .env_remove("NODE_OPTIONS")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/seeded.mjs"))
        .stdin(Stdio::piped())
        .stdout(stdout.try_clone().unwrap())
        .stderr(stderr.try_clone().unwrap())
        .spawn()
        .expect("seeded differential tests require Node.js");
    let mut stdin = child.stdin.take().unwrap();
    let input = batch.to_string();
    let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()));
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if start.elapsed() > Duration::from_secs(10) {
            child.kill().unwrap();
            child.wait().unwrap();
            let _ = writer.join();
            panic!("Node oracle exceeded 10-second budget");
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    stderr.seek(SeekFrom::Start(0)).unwrap();
    let mut diagnostic = String::new();
    stderr.read_to_string(&mut diagnostic).unwrap();
    assert!(status.success(), "Node: {diagnostic}");
    assert!(diagnostic.is_empty(), "Node: {diagnostic}");
    writer.join().unwrap().unwrap();
    assert!(stdout.metadata().unwrap().len() < 16 * 1024 * 1024);
    stdout.seek(SeekFrom::Start(0)).unwrap();
    serde_json::from_reader(BufReader::new(stdout)).unwrap()
}

const SEEDS: [u64; 3] = [0x005e_edc1, 0xdead_beef, 0x1234_5678_9abc_def0];
const EXTENSIONS: u64 = DIV | FP | BULK;

#[derive(Debug, PartialEq)]
struct Batch {
    seed: u64,
    wasm: Vec<u8>,
    calls: Vec<Value>,
}

/// Fixed xorshift stream with no OS entropy or profile-dependent overflow.
struct Rng(u64);
impl Rng {
    /// Advances the stream by one word so the same seed reproduces the same fixtures.
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

/// Describes an export call with decimal-string argument bits and an optional memory snapshot.
fn invocation(entry: &str, width: u32, args: &[u64], memory: bool) -> Value {
    json!({"entry":entry, "width":width, "args":args.iter().map(u64::to_string).collect::<Vec<_>>(), "memory":memory})
}

/// Combines seeded operands with arithmetic edges, overlapping copies and nested calls under a deep operand prefix.
fn corpus() -> Vec<Batch> {
    let mut batches = Vec::new();
    for seed in SEEDS {
        let mut rng = Rng(seed);
        for width in [32, 64] {
            let ty = format!("i{width}");
            let mask = if width == 32 {
                u32::MAX as u64
            } else {
                u64::MAX
            };
            let sign = 1u64 << (width - 1);
            let mut source = String::from("(module");
            for op in ["div_s", "div_u", "rem_s", "rem_u"] {
                source += &format!(
                    "(func (export \"{op}\") (param {ty} {ty}) (result {ty}) local.get 0 local.get 1 {ty}.{op})"
                );
            }
            source += &format!(
                "(func (export \"copysign\") (param {ty} {ty}) (result {ty}) local.get 0 f{width}.reinterpret_{ty} local.get 1 f{width}.reinterpret_{ty} f{width}.copysign {ty}.reinterpret_f{width})"
            );
            for (entry, op) in [("sat", "trunc_sat"), ("trunc", "trunc")] {
                source += &format!(
                    "(func (export \"{entry}\") (param {ty} {ty}) (result {ty}) local.get 0 f{width}.reinterpret_{ty} {ty}.{op}_f{width}_s)"
                );
            }
            let extend = if width == 64 { "i64.extend_i32_u" } else { "" };
            source += &format!(
                "(func (export \"lt\") (param {ty} {ty}) (result {ty}) local.get 0 f{width}.reinterpret_{ty} local.get 1 f{width}.reinterpret_{ty} f{width}.lt {extend})"
            );
            source +=
                &format!("(func (export \"mix\") (param {ty} {ty}) (result {ty}) local.get 0");
            for _ in 0..8 {
                let op = ["add", "sub", "mul", "xor", "rotl", "shr_s"][(rng.next() % 6) as usize];
                let bits = rng.next() & mask;
                source += &format!(" {ty}.const {bits} {ty}.{op}");
            }
            source += " local.get 1 ";
            source += &format!("{ty}.xor))");
            let edges: [u64; 12] = if width == 32 {
                [
                    0,
                    0x8000_0000,
                    1,
                    0x8000_0001,
                    0x007f_ffff,
                    0x0080_0000,
                    0x7f80_0000,
                    0xff80_0000,
                    0x7f80_1234,
                    0xffc0_5678,
                    0x3fc0_0000,
                    0xbfc0_0000,
                ]
            } else {
                [
                    0,
                    0x8000_0000_0000_0000,
                    1,
                    0x8000_0000_0000_0001,
                    0x000f_ffff_ffff_ffff,
                    0x0010_0000_0000_0000,
                    0x7ff0_0000_0000_0000,
                    0xfff0_0000_0000_0000,
                    0x7ff0_0000_0000_1234,
                    0xfff8_0000_0000_5678,
                    0x3ff8_0000_0000_0000,
                    0xbff8_0000_0000_0000,
                ]
            };
            let mut calls = Vec::new();
            for op in [
                "div_s", "div_u", "rem_s", "rem_u", "copysign", "sat", "trunc", "lt", "mix",
            ] {
                for index in 0..16 {
                    let mut args = [rng.next() & mask, rng.next() & mask];
                    if matches!(op, "div_s" | "div_u" | "rem_s" | "rem_u") {
                        match index {
                            0 => args[1] = 0,
                            1 => args = [sign, mask],
                            2 => args = [0, 1],
                            3 => args = [mask - 6, 3],
                            _ => {}
                        }
                    } else if index < edges.len() {
                        args[0] = edges[index];
                        args[1] = edges[(index + 5) % edges.len()];
                    }
                    calls.push(invocation(op, width, &args, false));
                }
            }
            batches.push(Batch {
                seed,
                wasm: wat::parse_str(source).unwrap(),
                calls,
            });
        }
        // Private memory is intentional: exported memories cannot use software BULK.
        // A load-only Wasm probe lets the independent engine inspect every byte even after traps.
        let data: String = (0..64)
            .map(|_| format!("\\{:02x}", rng.next() as u8))
            .collect();
        let mut source = format!(
            r#"(module (memory 1)
            (data (i32.const 0) "{data}")
            (func (export "peek") (param i32) (result i32) local.get 0 i32.load8_u)
            (func $rec (param i32) (result i32)
                local.get 0 i32.eqz if (result i32) i32.const 7 else
                local.get 0 local.get 0 i32.const 1 i32.sub call $rec i32.add end)
            (func (export "run") (param i32 i32 i32 i32 i32) (result i32 i32) (local i32)
                i32.const 120 local.get 3 i32.store
                i32.const 64 local.get 3 i32.const 32 memory.fill
                local.get 0 local.get 1 local.get 2 memory.copy
                local.get 4 local.set 5
                block $done loop $loop
                    local.get 5 i32.eqz br_if $done
                    i32.const 124 i32.const 124 i32.load local.get 5 i32.add i32.store
                    local.get 5 i32.const 1 i32.sub local.set 5 br $loop
                end end
                block (result i32) i32.const 99 local.get 3 i32.const 1 i32.and br_if 0
                    drop i32.const 101 end
        "#
        );
        // More than 32 live operands cross nested calls and exercise extended stack placement.
        for _ in 0..70 {
            source += &format!(" i32.const {}", rng.next() as u32);
        }
        source += " i32.const 4 call $rec";
        for _ in 0..70 {
            source += " i32.add";
        }
        source += "))";
        let mut calls = Vec::new();
        for index in 0..16 {
            let mut args = [
                rng.next() % 80,
                rng.next() % 80,
                rng.next() % 24,
                rng.next() & u32::MAX as u64,
                rng.next() % 9,
            ];
            match index {
                0 => args[..3].copy_from_slice(&[8, 0, 32]), // backward overlap
                1 => args[..3].copy_from_slice(&[0, 8, 32]), // forward overlap
                2 => args[..3].copy_from_slice(&[4, 4, 16]),
                3 => args[..3].copy_from_slice(&[65536, 65536, 0]),
                4 => args[..3].copy_from_slice(&[65535, 0, 2]),
                5 => args[..3].copy_from_slice(&[0, 65535, 2]),
                6 => args[..3].copy_from_slice(&[65537, 0, 0]),
                7 => args[..3].copy_from_slice(&[65535, 1, 1]),
                _ => {}
            }
            calls.push(invocation("run", 32, &args, true));
        }
        batches.push(Batch {
            seed,
            wasm: wat::parse_str(source).unwrap(),
            calls,
        });
    }
    batches
}

/// Encodes module bytes or a memory snapshot as hex without changing byte order.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Runs one native invocation and returns its observation, whether it used an optional word, and its peak call depth.
fn replay(image: &Image, features: u64, call: &Value) -> (Value, bool, usize) {
    let args: Vec<u64> = call["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().parse().unwrap())
        .collect();
    let mut cpu = Cpu::with_config(
        image,
        call["entry"].as_str().unwrap(),
        &args,
        Config {
            features,
            ..Config::default()
        },
    )
    .unwrap();
    let mut optional = false;
    let mut depth = 0;
    let mut stack_peak = 0;
    for _ in 0..20_000 {
        let word = image.words[(cpu.pc / 4) as usize];
        assert!(c1_isa::validate_word(word, features));
        optional |= !c1_isa::validate_word(word, 0);
        depth = depth.max(cpu.depth);
        stack_peak = stack_peak.max(cpu.stack.len());
        let outcome = match cpu.step() {
            Err(fault) => Some(json!({"trap":fault.cause})),
            Ok(()) => cpu.result.as_ref().map(
                |values| json!({"values":values.iter().map(u64::to_string).collect::<Vec<_>>()}),
            ),
        };
        if let Some(mut outcome) = outcome {
            if call["memory"] == true {
                outcome["memory"] = json!(hex(&cpu.memories[0]));
                if call["entry"] == "run" && args.len() == 5 && cpu.result.is_some() {
                    assert!(stack_peak > 70, "deep operand prefix was not exercised");
                }
            }
            return (outcome, optional, depth);
        }
    }
    panic!("instruction budget exhausted: {call} features={features:#x}");
}

/// Checks outcomes against Node and uses executed words and call depth to show the profiles took different paths.
#[test]
fn seeded_corpus_matches_independent_node_on_both_real_targets() {
    let corpus = corpus();
    assert_eq!(corpus, self::corpus(), "generation must be reproducible");
    assert_eq!(corpus.len(), 9);
    assert_eq!(
        corpus
            .iter()
            .map(|b| &b.wasm)
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        9
    );
    let request: Vec<Value> = corpus
        .iter()
        .map(|b| json!({"wasm":hex(&b.wasm), "calls":b.calls}))
        .collect();
    let reference = node(json!(request));
    assert_eq!(reference.as_array().unwrap().len(), corpus.len());
    let mut cases = 0;
    let mut traps = std::collections::BTreeMap::new();
    let mut max_depth = [0; 2];
    let mut optional_runs = 0;
    let mut memory_cases = 0;
    let mut branches = std::collections::BTreeSet::new();
    for (batch_index, batch) in corpus.iter().enumerate() {
        let base = translate_with_features(&batch.wasm, 0).unwrap();
        let native = translate_with_features(&batch.wasm, EXTENSIONS).unwrap();
        assert_eq!(base.required, 0);
        assert_eq!(
            native.required,
            if batch.calls[0]["memory"] == true {
                BULK
            } else {
                DIV | FP
            }
        );
        assert_ne!(base.words, native.words);
        assert!(base.words.iter().all(|&w| c1_isa::validate_word(w, 0)));
        assert_eq!(
            reference[batch_index].as_array().unwrap().len(),
            batch.calls.len()
        );
        for (index, call) in batch.calls.iter().enumerate() {
            let expected = &reference[batch_index][index];
            if call["memory"] == true {
                memory_cases += 1;
                if let Some(value) = expected["values"][0].as_str() {
                    branches.insert(value.to_string());
                }
            }
            if let Some(trap) = expected["trap"].as_u64() {
                *traps.entry(trap).or_insert(0usize) += 1;
            }
            for (profile, (image, features)) in
                [(&base, 0), (&native, EXTENSIONS)].into_iter().enumerate()
            {
                let (actual, optional, depth) = replay(image, features, call);
                assert_eq!(
                    compare(&actual, expected),
                    Ok(()),
                    "seed={:#x} module={batch_index} case={index} profile={features:#x} call={call}",
                    batch.seed
                );
                if call["entry"] != "mix" {
                    // Numeric helper calls disappear only in the extension image;
                    // Bulk runs also have explicit user calls, so check optional execution there.
                    assert_eq!(optional, profile == 1);
                    if profile == 0 {
                        assert!(depth > 0);
                    } else if call["memory"] != true {
                        assert_eq!(depth, 0);
                    }
                }
                max_depth[profile] = max_depth[profile].max(depth);
                if profile == 0 {
                    assert!(!optional);
                } else {
                    optional_runs += usize::from(optional);
                }
            }
            cases += 1;
        }
    }
    assert_eq!(cases, 912);
    assert_eq!(memory_cases, 48);
    assert_eq!(branches, ["99".to_string(), "101".to_string()].into());
    for cause in [0x10, 0x11, 0x12, 0x20] {
        assert!(traps.contains_key(&cause), "missing trap {cause:#x}");
    }
    assert!(max_depth.iter().all(|&d| d >= 4));
    assert!(optional_runs > 0);
    eprintln!(
        "seeded: seeds={} modules={} cases={cases} CPU runs={} memory_cases={memory_cases} traps={traps:?} optional_runs={optional_runs} max_depth={max_depth:?}",
        SEEDS.len(),
        corpus.len(),
        cases * 2
    );
}

/// Names the failing field without dumping two entire 64-KiB memories.
fn compare(actual: &Value, expected: &Value) -> Result<(), &'static str> {
    for field in ["values", "trap", "memory"] {
        if actual[field] != expected[field] {
            return Err(field);
        }
    }
    if actual != expected {
        return Err("schema");
    }
    Ok(())
}

/// Changes a native store without changing its return value, then checks that each comparison dimension can fail.
#[test]
fn negative_controls_detect_result_trap_and_memory_corruption() {
    let wasm = wat::parse_str(
        r#"(module (memory 1)
        (func (export "peek") (param i32) (result i32) local.get 0 i32.load8_u)
        (func (export "run") (result i32) i32.const 0 i32.const 42 i32.store i32.const 42))"#,
    )
    .unwrap();
    let call = invocation("run", 32, &[], true);
    let reference = node(json!([{"wasm":hex(&wasm),"calls":[call]}]));
    let image = translate_with_features(&wasm, 0).unwrap();
    let (actual, _, _) = replay(&image, 0, &call);
    let expected = &reference[0][0];
    assert_eq!(compare(&actual, expected), Ok(()));
    // Mutate only native code, not the Wasm sent to Node. The store changes but
    // the returned 42 does not: a result-only comparator would miss this defect.
    let mut changed_image = image.clone();
    let literal = changed_image
        .words
        .iter_mut()
        .find(|w| **w == 0x0400_002a)
        .unwrap();
    *literal ^= 1;
    let (changed, _, _) = replay(&changed_image, 0, &call);
    assert_eq!(changed["values"], expected["values"]);
    assert_eq!(compare(&changed, expected), Err("memory"));
    let mut corrupt = actual.clone();
    corrupt["values"][0] = json!("43");
    assert_eq!(compare(&corrupt, expected), Err("values"));
    let mut corrupt = actual.clone();
    corrupt["trap"] = json!(0x10);
    assert_eq!(compare(&corrupt, expected), Err("trap"));
    let mut corrupt = actual.clone();
    let mut bytes = corrupt["memory"].as_str().unwrap().to_string();
    bytes.replace_range(0..2, "ff");
    corrupt["memory"] = json!(bytes);
    assert_eq!(compare(&corrupt, expected), Err("memory"));
}

/// Uses a mutable global and a maximum `i64` bit pattern to catch instance reuse or lossy JS number conversion.
#[test]
fn batch_oracle_uses_fresh_instances_and_exact_integer_bits() {
    let wasm = wat::parse_str(
        r#"(module
        (global $g (mut i32) (i32.const 0))
        (func (export "run") (param i64) (result i64)
          global.get $g i32.const 1 i32.add global.set $g
          local.get 0 global.get $g i64.extend_i32_u i64.add))"#,
    )
    .unwrap();
    let hex: String = wasm.iter().map(|b| format!("{b:02x}")).collect();
    let call = json!({"entry":"run", "width":64, "args":[u64::MAX.to_string()]});
    let observed = node(json!([{"wasm":hex,"calls":[call,call]}]));
    assert_eq!(observed, json!([[{"values":["0"]},{"values":["0"]}]]));
}
