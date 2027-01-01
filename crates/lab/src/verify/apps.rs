//! Bounded, independent app comparison; no debugger session state is reused.
use super::{hex, node};
use crate::{Debugger, Mode, Program, Settings, Translation};
use anyhow::{Result, bail, ensure};
use c1_isa::{DEFAULT_FEATURES, Ty};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// Compare fresh executions of the exact Wasm bytes on Node and both C1 targets.
/// Accepts import-free `run(0..4 i32) -> i32`, with unsigned raw argument bits.
/// Returns `{status: "match"|"mismatch"|"unavailable", detail: string}`. Unsupported
/// inputs, resource exhaustion, and missing Node are unavailable, never matches.
/// A memory must be unshared Memory32, initially at most two pages, with exactly
/// one export (any name). All its bytes and length are compared even after traps.
/// Unexported/aliased memories, starts and memory/table growth are unavailable.
/// Input is capped at 16 MiB (including Rust debug data); growth is rejected, execution is instruction/time
/// bounded, and this function never invokes a shell or changes a paused session.
pub fn compare_app(bytes: &[u8], args: &[u64]) -> Value {
    compare(bytes, args)
        .unwrap_or_else(|e| json!({"status":"unavailable", "detail":format!("{e:#}")}))
}

/// Admit a restricted app before any instance or reference execution is created.
fn prepare(bytes: &[u8], args: &[u64], features: u64) -> Result<Program> {
    ensure!(bytes.len() <= 16 << 20, "App exceeds 16 MiB input limit");
    ensure!(
        args.len() <= 4 && args.iter().all(|&a| a <= u32::MAX as u64),
        "Expected 0..4 raw i32 arguments"
    );
    let p = Program::translate(
        bytes.to_vec(),
        false,
        "run",
        &args.iter().map(u64::to_string).collect::<Vec<_>>(),
        features,
        Translation::Portable,
    )?;
    ensure!(
        p.signature().params.iter().all(|&t| t == Ty::I32) && p.signature().results == [Ty::I32],
        "Expected run(0..4 i32) -> i32"
    );
    ensure!(p.image.start.is_none(), "Start functions are not supported");
    ensure!(
        p.image.memories.len() <= 1
            && p.image
                .memories
                .iter()
                .all(|m| !m.wide && !m.shared && m.min <= 2),
        "Expected at most one unshared Memory32 with at most two initial pages"
    );
    ensure!(
        p.image.tables.iter().all(|t| !t.wide && t.min <= 4096) && p.image.tables.len() <= 4,
        "Table resource limit exceeded"
    );
    ensure!(
        !p.image
            .wasm
            .iter()
            .any(|op| op.text.starts_with("memory.grow") || op.text.starts_with("table.grow")),
        "memory.grow and table.grow are not supported by bounded app comparison"
    );
    Ok(p)
}

/// Collect terminal bits/cause only after a bounded C1 run actually finishes.
fn run(p: &Program, features: u64) -> Result<Value> {
    let mut native = Debugger::configured(
        p,
        Settings {
            features,
            memory_pages: 2,
            ..Settings::default()
        },
    )?;
    let start = Instant::now();
    for _ in 0..200 {
        native.execute(Mode::Run, &[], 10_000);
        if native.finished() {
            break;
        }
        ensure!(
            start.elapsed() < Duration::from_secs(3),
            "C1 execution timed out"
        );
    }
    if let Some(e) = &native.error {
        bail!("{e}");
    }
    ensure!(native.finished(), "C1 instruction budget exhausted");
    let mut outcome = if let Some(f) = native.fault {
        // Platform/resource faults do not have independent Wasm semantics.
        ensure!(
            matches!(f.cause, 0x02 | 0x10..=0x12 | 0x20 | 0x40..=0x42),
            "C1 resource or unsupported trap cause {}",
            f.cause
        );
        json!({"trap":f.cause})
    } else {
        json!({"values":native.cpu.result.as_ref().unwrap().iter().map(u64::to_string).collect::<Vec<_>>()})
    };
    outcome["memories"] = json!(
        native
            .cpu
            .memories
            .iter()
            .map(|m| hex(m))
            .collect::<Vec<_>>()
    );
    Ok(outcome)
}

/// Require independent Node, base and extended terminal evidence to agree.
fn compare(bytes: &[u8], args: &[u64]) -> Result<Value> {
    let base = prepare(bytes, args, 0)?;
    let extended = prepare(bytes, args, DEFAULT_FEATURES)?;
    let expected = node(
        &json!({"wasm":hex(bytes),"appMemoryCount":base.image.memories.len(),"entry":"run","params":vec!["i32";args.len()],"results":["i32"],"args":args.iter().map(u64::to_string).collect::<Vec<_>>()}),
    )?;
    if let Some(e) = expected.get("error") {
        bail!("Node WebAssembly: {e}");
    }
    validate_reference(&expected, base.image.memories.len())?;
    let a = run(&base, 0)?;
    let b = run(&extended, DEFAULT_FEATURES)?;
    Ok(verdict(&expected, &a, &b))
}

/// Treat incomplete or malformed oracle evidence as unavailable, never a match.
fn validate_reference(value: &Value, memory_count: usize) -> Result<()> {
    let result = value["values"].as_array().is_some_and(|values| {
        values.len() == 1
            && values[0]
                .as_str()
                .is_some_and(|s| s.parse::<u32>().is_ok_and(|n| n.to_string() == s))
    });
    let trap = value["trap"]
        .as_u64()
        .is_some_and(|cause| matches!(cause, 0x02 | 0x10..=0x12 | 0x20 | 0x40..=0x42));
    ensure!(
        value.as_object().is_some_and(|o| o.len() == 2) && (result ^ trap),
        "Malformed Node terminal evidence"
    );
    ensure!(
        value["memories"].as_array().is_some_and(|memories| {
            memories.len() == memory_count
                && memories.iter().all(|memory| {
                    memory.as_str().is_some_and(|s| {
                        s.len() <= 262144
                            && s.len() % 2 == 0
                            && s.bytes()
                                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
                    })
                })
        }),
        "Missing or malformed Node memory evidence"
    );
    Ok(())
}

/// Compare complete observations, explaining the first differing byte on each target.
fn verdict(expected: &Value, a: &Value, b: &Value) -> Value {
    let mut differences = Vec::new();
    for (name, actual) in [("base", a), ("extended", b)] {
        if actual != expected {
            let left = expected["memories"].as_array().unwrap();
            let right = actual["memories"].as_array().unwrap();
            for (index, (l, r)) in left.iter().zip(right).enumerate() {
                let (l, r) = (l.as_str().unwrap(), r.as_str().unwrap());
                if let Some(offset) = l.bytes().zip(r.bytes()).position(|(x, y)| x != y) {
                    differences.push(format!(
                        "{name} memory {index} differs at byte {}",
                        offset / 2
                    ));
                } else if l.len() != r.len() {
                    differences.push(format!("{name} memory {index} length differs"));
                }
            }
        }
    }
    if a == expected && b == expected {
        return json!({"status":"match", "detail":format!("Node, base and extended C1 agree: {}.", summary(expected))});
    }
    let mut detail = vec![format!(
        "Node: {} · base: {} · extended: {}",
        summary(expected),
        summary(a),
        summary(b)
    )];
    detail.extend(differences);
    json!({"status":"mismatch", "detail":detail.join("; ")})
}

/// Show the outcome once per agreement, without sending raw guest memory to the UI.
fn summary(value: &Value) -> String {
    let outcome = match value["trap"].as_u64() {
        Some(cause) => format!("trap {cause}"),
        None => format!("returned {}", value["values"][0].as_str().unwrap()),
    };
    match value["memories"][0].as_str() {
        Some(data) => format!("{outcome}, {} bytes compared", data.len() / 2),
        None => format!("{outcome}, no memory"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A failed reference engine cannot certify either implementation.
    #[test]
    fn rejects_missing_or_malformed_reference_evidence() {
        for value in [
            json!({}),
            json!({"values":["0"]}),
            json!({"trap":2,"memories":["xz"]}),
            json!({"values":["4294967296"],"memories":[]}),
            json!({"trap":2,"values":["0"],"memories":[]}),
        ] {
            assert!(validate_reference(&value, 0).is_err(), "{value}");
        }
        assert!(validate_reference(&json!({"values":["4294967295"],"memories":[]}), 0).is_ok());
    }

    /// A matching trap must not hide a difference at the last possible address.
    #[test]
    fn actual_node_and_cpu_pretrap_snapshots_discriminate_high_byte_writes() {
        let bytes = |value| {
            wat::parse_str(format!(
                r#"(module (memory (export "memory") 2)
          (func (export "run") (result i32)
            i32.const 131071 i32.const {value} i32.store8 unreachable))"#
            ))
            .unwrap()
        };
        let original = bytes(173);
        let reference = node(&json!({"wasm":hex(&original),"appMemoryCount":1,
            "entry":"run","params":[],"results":["i32"],"args":[]}))
        .unwrap();
        assert_eq!(reference["trap"], 2);
        assert_eq!(&reference["memories"][0].as_str().unwrap()[262142..], "ad");
        for features in [0, DEFAULT_FEATURES] {
            let p = prepare(&original, &[], features).unwrap();
            let actual = run(&p, features).unwrap();
            assert_eq!(actual, reference);
            let altered = prepare(&bytes(174), &[], features).unwrap();
            let different = run(&altered, features).unwrap();
            let result = verdict(&reference, &actual, &different);
            assert_eq!(result["status"], "mismatch");
            assert!(result["detail"].as_str().unwrap().contains("131071"));
        }
    }

    /// Perturb each profile separately to catch asymmetric comparisons.
    #[test]
    fn detects_one_sided_results_traps_memory_and_lengths() {
        let reference = json!({"trap":2,"memories":["00".repeat(131072)]});
        for side in 0..2 {
            for change in 0..4 {
                let mut changed = reference.clone();
                match change {
                    0 => changed["trap"] = json!(0x20),
                    1 => {
                        changed.as_object_mut().unwrap().remove("trap");
                        changed["values"] = json!(["0"]);
                    }
                    2 => {
                        let mut memory = "00".repeat(131072);
                        memory.replace_range(262142..262144, "ad");
                        changed["memories"] = json!([memory]);
                    }
                    _ => changed["memories"] = json!(["00".repeat(65536)]),
                }
                let (a, b) = if side == 0 {
                    (&changed, &reference)
                } else {
                    (&reference, &changed)
                };
                let result = verdict(&reference, a, b);
                assert_eq!(
                    result["status"], "mismatch",
                    "side={side}, change={change}: {result}"
                );
                if change == 2 {
                    assert!(
                        result["detail"].as_str().unwrap().contains("131071"),
                        "{result}"
                    );
                }
            }
        }
    }
}
