;; run(value, index): 0 doubles, 1 squares, 2 is null, 3 has a different type.
(module
  (type $unary (func (param i32) (result i32)))
  (table 4 funcref)
  (func $double (type $unary) local.get 0 i32.const 2 i32.mul)
  (func $square (type $unary) local.get 0 local.get 0 i32.mul)
  (func $other (result i32) i32.const 7)
  (elem (i32.const 0) $double $square)
  (elem (i32.const 3) $other)
  (func (export "run") (param i32 i32) (result i32)
    local.get 0
    local.get 1
    call_indirect (type $unary)
    i32.const 1
    i32.add))
