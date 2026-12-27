;; Step over memory.copy in Wasm and look at Memory starting at address 0.
;; 01 02 03 04 05 becomes 01 01 02 03 04. The last byte (4) is the result.
(module
  (memory 1)
  (data (i32.const 0) "\01\02\03\04\05")

  (func (export "run") (result i32)
    i32.const 1   ;; destination
    i32.const 0   ;; source
    i32.const 4   ;; byte count: the two ranges overlap
    memory.copy

    i32.const 4
    i32.load8_u))
