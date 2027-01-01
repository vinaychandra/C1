;; A sends two numbers to B. Page 0 is private, page 1 is shared.
(module
  (import "board" "memory" (memory 2 2))
  (import "c1" "context_yield" (func $yield (result i32)))
  (func (export "run") (param $x i32) (param $y i32) (result i32)
    (i32.store (i32.const 65536) (local.get $x))
    (i32.store (i32.const 65540) (local.get $y))
    ;; Publish the request last. A turn is not a guarantee of a reply.
    (i32.store (i32.const 65548) (i32.const 1))
    (loop $wait
      (drop (call $yield))
      (br_if $wait (i32.ne (i32.load (i32.const 65548)) (i32.const 2))))
    (i32.load (i32.const 65544))))
