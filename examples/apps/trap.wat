;; Write the last byte, then trap. Change 0 to 2 in the argument box.
(module
  (memory (export "memory") 1 1)
  (func (export "run") (param $divisor i32) (result i32)
    (i32.store8 (i32.const 65535) (i32.const 42))
    (i32.div_u (i32.const 84) (local.get $divisor))))
