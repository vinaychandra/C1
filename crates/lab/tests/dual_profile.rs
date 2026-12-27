//! Native profile checks for decoding, operand records and optional arithmetic.
//! Raw words isolate fault precedence; translated fixtures compare baseline helpers with extension instructions.

use c1_cpu::{Config, Cpu};
use c1_isa::{BULK, DIV, FP, Function, Image, Memory};
use c1_translate::translate_with_features;
use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

/// Starts the named export with an explicit CPU feature mask and otherwise default limits.
fn cpu<'a>(image: &'a Image, features: u64, entry: &str, args: &[u64]) -> Cpu<'a> {
    Cpu::with_config(
        image,
        entry,
        args,
        Config {
            features,
            ..Config::default()
        },
    )
    .unwrap()
}

/// Wraps hand-encoded words in a single exported function so tests can bypass the translator.
fn raw(words: Vec<u32>) -> Image {
    Image {
        words,
        functions: vec![Function {
            peak: 8,
            ..Function::default()
        }],
        exports: [("run".into(), 0)].into(),
        ..Image::default()
    }
}

/// Makes the disabled `FILL.X` fault before its missing record is read, with stack and memory untouched in both cases.
#[test]
fn d1_optional_primary_precedes_record_read_and_preserves_inputs() {
    // Three actual operands precede FILL.X at PC 12. P24=2 targets byte 24.
    const FILL_X: u32 = 0xc400_0002;
    let mut image = raw(vec![0x0400_0004, 0x0400_00a5, 0x0400_0003, FILL_X]);
    image.memories.push(Memory {
        min: 1,
        ..Memory::default()
    });
    assert_eq!(c1_isa::record_address(FILL_X, 12), Some(24));
    for features in [0, BULK] {
        let mut c = cpu(&image, features, "run", &[]);
        for _ in 0..3 {
            c.step().unwrap();
        }
        assert_eq!(c.stack, [4, 0xa5, 3]);
        let fault = c.step().unwrap_err();
        assert_eq!((fault.pc, c.pc), (12, 12));
        if features == 0 {
            assert_eq!(
                (fault.cause, fault.info0, fault.info1),
                (0, u64::from(FILL_X), 0)
            );
        } else {
            // Safe-restart physical read, 8 bytes, record source, unmapped.
            assert_eq!((fault.cause, fault.info0, fault.info1), (0x60, 0, 0x11259));
        }
        assert_eq!(c.stack, [4, 0xa5, 3]);
        assert!(c.memories[0].iter().all(|&x| x == 0));
    }
    // Control: providing exactly that record makes the supported instruction succeed.
    image.records.insert(24, 0);
    let mut c = cpu(&image, BULK, "run", &[]);
    for _ in 0..4 {
        c.step().unwrap();
    }
    assert_eq!(c.pc, 16);
    assert!(c.stack.is_empty());
    assert_eq!(&c.memories[0][3..8], &[0, 0xa5, 0xa5, 0xa5, 0]);
}

/// Checks a translated wide-offset load and uses nonzero record padding to test the disassembler's illegal annotation.
#[test]
fn d2_producer_emits_zero_padding_and_disassembler_flags_corruption() {
    let bytes = wat::parse_str(
        r#"(module (memory 2)
        (data (i32.const 65536) "\2a\00\00\00")
        (func (export "run") (result i32) i32.const 0 i32.load offset=65536))"#,
    )
    .unwrap();
    let mut image = translate_with_features(&bytes, 0).unwrap();
    let (index, &word) = image
        .words
        .iter()
        .enumerate()
        .find(|(_, w)| *w >> 24 == 0x60)
        .unwrap();
    let pc = index as u64 * 4;
    let address = c1_isa::record_address(word, pc).unwrap();
    assert_eq!(image.records[&address], 65536);
    assert_eq!(image.records[&(address + 8)], 0);
    assert!(!c1_isa::disassemble(word, pc, &image.records).starts_with(".word"));

    let mut c = cpu(&image, 0, "run", &[]);
    for _ in 0..16 {
        c.step().unwrap();
        if c.result.is_some() {
            break;
        }
    }
    assert_eq!(c.result.as_deref(), Some(&[42][..]));

    // No producer/sealer API accepts a prebuilt Image. The negative control
    // checks the diagnostic only, not rejection at publication or execution.
    image.records.insert(address + 8, 1 << 63);
    assert!(c1_isa::disassemble(word, pc, &image.records).ends_with("; illegal"));
}

/// Checks that a reserved variant and a negative record target report illegal words without consuming the operand.
#[test]
fn d2_illegal_variant_and_nonrepresentable_p24_target_are_not_record_faults() {
    // The index is invalid too; the unsupported variant must win over it.
    let mut image = raw(vec![0x0400_0007, 0xbf00_0002]);
    image.records.extend([(16, 0), (24, 63 << 32 | 999)]);
    let mut c = cpu(&image, 0, "run", &[]);
    c.step().unwrap();
    let fault = c.step().unwrap_err();
    assert_eq!(
        (fault.pc, fault.cause, fault.info0, fault.info1),
        (4, 0, 0xbf00_0002, 0)
    );
    assert_eq!((c.pc, c.stack.as_slice()), (4, &[7][..]));

    // Start at PC 4: align_down(4, 8) + (-1)*8 is below zero.
    let image = raw(vec![0x0400_0007, 0x60ff_ffff]);
    let mut c = cpu(&image, 0, "run", &[]);
    c.step().unwrap();
    let fault = c.step().unwrap_err();
    assert_eq!(
        (fault.pc, fault.cause, fault.info0, fault.info1),
        (4, 0, 0x60ff_ffff, 0)
    );
    assert_eq!((c.pc, c.stack.as_slice()), (4, &[7][..]));
}

/// Separates supported `CPU.INFO` queries from zero-valued unknown queries and rejection of the old trap encoding.
#[test]
fn d2_cpu_info_unknown_queries_return_zero_and_retired_trap_is_illegal() {
    const INFO: u32 = 0xe014_0000;
    for features in [0, DIV | FP] {
        for (query, expected) in [(1, features), (2, 0), (3, 40), (0x4321, 0)] {
            let image = raw(vec![0x0400_0000 | query, INFO]);
            let mut c = cpu(&image, features, "run", &[]);
            c.step().unwrap();
            c.step().unwrap();
            assert_eq!((c.pc, c.stack.as_slice()), (8, &[expected][..]));
        }
        let image = raw(vec![0x0400_000a, 0x0400_000b, 0x1f00_0001]);
        let mut c = cpu(&image, features, "run", &[]);
        c.step().unwrap();
        c.step().unwrap();
        let f = c.step().unwrap_err();
        assert_eq!((f.pc, f.cause, f.info0, f.info1), (8, 0, 0x1f00_0001, 0));
        assert_eq!(c.stack, [10, 11]);
    }
}

/// Sends raw integer bit patterns to the independent Wasm oracle as decimal strings.
fn node(wasm_hex: &str, entry: &str, ty: &str, args: &[u64]) -> Value {
    let mut child = Command::new("node")
        .env_remove("NODE_OPTIONS")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/src/oracle.mjs"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("D3 requires a real Node.js WebAssembly engine");
    let request = json!({
        "wasm": wasm_hex, "entry": entry, "params": vec![ty; args.len()], "results": [ty],
        "args": args.iter().map(u64::to_string).collect::<Vec<_>>()
    });
    child
        .stdin
        .take()
        .unwrap()
        .write_all(request.to_string().as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "Node: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

/// Returns one result or fault cause and checks that execution took the intended helper or extension path.
fn replay(image: &Image, features: u64, entry: &str, args: &[u64]) -> Result<u64, u16> {
    let mut c = cpu(image, features, entry, args);
    let mut saw_helper = false;
    let mut saw_optional = false;
    for _ in 0..4096 {
        let index = (c.pc / 4) as usize;
        let word = image.words[index];
        assert!(c1_isa::validate_word(word, features), "{entry}: {word:08x}");
        saw_helper |= c.depth > 0;
        saw_optional |= !c1_isa::validate_word(word, 0);
        let result = match c.step() {
            Ok(()) => c.result.as_ref().map(|r| {
                assert_eq!(r.len(), 1);
                Ok(r[0])
            }),
            Err(fault) => {
                assert_eq!(fault.pc, c.pc);
                assert_ne!(fault.cause, 1, "retired emulation entry");
                let origin = image.origins[index].unwrap();
                assert!(image.wasm[origin].text.ends_with(entry));
                Some(Err(fault.cause))
            }
        };
        if let Some(result) = result {
            assert_eq!(
                saw_helper,
                features == 0,
                "{entry}: real local helper frame"
            );
            assert_eq!(
                saw_optional,
                features != 0,
                "{entry}: actual optional instruction"
            );
            return result;
        }
    }
    panic!("{entry} did not terminate in profile {features:#x}");
}

/// Checks both C1 profiles and Node against exact bits or trap causes for hand-picked integer and float edge cases.
#[test]
fn d3_numeric_helpers_and_native_instructions_agree_with_node() {
    for (width, sign, maximum, infinity, payload, quiet_payload) in [
        (
            32,
            0x8000_0000,
            0xffff_ffff,
            0x7f80_0000,
            0x7f80_1234,
            0x7fc0_5678,
        ),
        (
            64,
            0x8000_0000_0000_0000,
            u64::MAX,
            0x7ff0_0000_0000_0000,
            0x7ff0_0000_0000_1234,
            0x7ff8_0000_0000_5678,
        ),
    ] {
        let ty = format!("i{width}");
        // Integer-only JS boundary, including for signaling-NaN inputs and results.
        let bytes = wat::parse_str(format!(
            r#"(module
          (func (export "div_s") (param {ty} {ty}) (result {ty}) local.get 0 local.get 1 {ty}.div_s)
          (func (export "div_u") (param {ty} {ty}) (result {ty}) local.get 0 local.get 1 {ty}.div_u)
          (func (export "rem_s") (param {ty} {ty}) (result {ty}) local.get 0 local.get 1 {ty}.rem_s)
          (func (export "rem_u") (param {ty} {ty}) (result {ty}) local.get 0 local.get 1 {ty}.rem_u)
          (func (export "copysign") (param {ty} {ty}) (result {ty})
            local.get 0 f{width}.reinterpret_{ty} local.get 1 f{width}.reinterpret_{ty}
            f{width}.copysign {ty}.reinterpret_f{width})
          (func (export "min") (param {ty} {ty}) (result {ty})
            local.get 0 f{width}.reinterpret_{ty} local.get 1 f{width}.reinterpret_{ty}
            f{width}.min {ty}.reinterpret_f{width})
          (func (export "sat_s") (param {ty}) (result {ty})
            local.get 0 f{width}.reinterpret_{ty} {ty}.trunc_sat_f{width}_s)
          (func (export "sat_u") (param {ty}) (result {ty})
            local.get 0 f{width}.reinterpret_{ty} {ty}.trunc_sat_f{width}_u))"#
        ))
        .unwrap();
        let wasm_hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let base = translate_with_features(&bytes, 0).unwrap();
        let native = translate_with_features(&bytes, DIV | FP).unwrap();
        assert_eq!((base.required, native.required), (0, DIV | FP));
        assert!(
            base.words
                .iter()
                .all(|&word| c1_isa::validate_word(word, 0))
        );
        let run = |entry, args: &[u64], expected: Result<u64, u16>| {
            let reference = node(&wasm_hex, entry, &ty, args);
            let expected_json = match expected {
                Ok(bits) => json!({"values": [bits.to_string()]}),
                Err(cause) => json!({"trap": cause}),
            };
            assert_eq!(reference, expected_json, "Node {ty} {entry} {args:x?}");
            for (image, features) in [(&base, 0), (&native, DIV | FP)] {
                let actual = replay(image, features, entry, args);
                assert_eq!(actual, expected, "C1 {features:#x} {ty} {entry} {args:x?}");
            }
        };
        for op in ["div_s", "div_u", "rem_s", "rem_u"] {
            run(op, &[7, 0], Err(0x10));
        }
        run("div_s", &[sign, maximum], Err(0x11));
        run("rem_s", &[sign, maximum], Ok(0));
        run("div_s", &[maximum - 6, 3], Ok(maximum - 1)); // -7 / 3 = -2
        run("rem_s", &[maximum - 6, 3], Ok(maximum)); // -7 % 3 = -1
        run("copysign", &[payload, sign], Ok(payload | sign));
        run("copysign", &[quiet_payload | sign, 0], Ok(quiet_payload));
        run("min", &[0, sign], Ok(sign));
        run("min", &[sign, 0], Ok(sign));
        for (input, signed, unsigned) in [
            (infinity, sign - 1, maximum),
            (infinity | sign, sign, 0),
            (payload, 0, 0),
            (sign, 0, 0),
        ] {
            run("sat_s", &[input], Ok(signed));
            run("sat_u", &[input], Ok(unsigned));
        }
    }
}
