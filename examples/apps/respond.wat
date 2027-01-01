;; B replies through the shared page. Try changing i32.mul to i32.add.
(module
  (import "board" "memory" (memory 2 2))
  (import "c1" "context_yield" (func $yield (result i32)))
  (func (export "run") (result i32)
    (block $ready
      (loop $wait
        (br_if $ready (i32.eq (i32.load (i32.const 65548)) (i32.const 1)))
        (drop (call $yield))
        (br $wait)))
    (i32.store (i32.const 65544)
      (i32.mul (i32.load (i32.const 65536)) (i32.load (i32.const 65540))))
    (i32.store (i32.const 65548) (i32.const 2))
    (i32.const 1))) ;; Number served, not the answer A reads.
