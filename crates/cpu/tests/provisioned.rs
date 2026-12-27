use c1_cpu::{Config, Cpu};
use c1_isa::{Function, Image, Table};
fn image(words: Vec<u32>) -> Image {
    let mut i = Image {
        words,
        ..Default::default()
    };
    i.functions.push(Function {
        peak: 8,
        ..Default::default()
    });
    i.exports.insert("run".into(), 0);
    i
}
#[test]
fn indirect_global_uses_protected_binding_not_value_bits() {
    let mut i = image(vec![0x27800000, 0x26800000]);
    i.globals = vec![123, 456];
    let mut config = Config::default();
    config.global_bindings.insert(0, 8);
    let mut c = Cpu::with_config(&i, "run", &[], config).unwrap();
    c.stack.push(99);
    c.step().unwrap();
    c.step().unwrap();
    assert_eq!(c.globals, vec![123, 99]);
    assert_eq!(c.stack, vec![99]);
}
#[test]
fn table_suffix_hidden_until_release_publication() {
    let mut i = image(vec![0x3e000000, 0x2a000000, 0x3f000000, 0x28000000]);
    i.tables.push(Table {
        min: 1,
        ..Default::default()
    });
    let config = Config {
        table_capacities: vec![2],
        trusted_table_growth: true,
        ..Default::default()
    };
    let mut c = Cpu::with_config(&i, "run", &[], config).unwrap();
    c.stack = vec![1, 7];
    c.step().unwrap();
    c.step().unwrap();
    assert_eq!(c.stack, vec![1]);
    c.stack = vec![2];
    c.step().unwrap();
    c.stack = vec![1];
    c.step().unwrap();
    assert_eq!(c.stack, vec![7]);
}
