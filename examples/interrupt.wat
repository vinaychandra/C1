;; Compile → Run to IRQ. The timer interrupts the child before 6 × 7.
;; The child stack holds 6 and 7. C1 Step into follows the handler.
;; C1 Step out resumes at i32.mul. Run finishes the child with 42.
;; Try again with Timer 0 and Inject IRQ to choose the moment yourself.
(module
  (import "c1" "domain_create_checked" (func $create (param i64) (result i64 i32)))
  (func (export "run") (param $launch i64) (result i64 i32)
    local.get $launch
    call $create)  ;; The parent gets the domain ID and status.

  (func (export "child") (result i32)
    i32.const 6
    i32.const 7    ;; Timer 4: two parent steps, then two child steps.
    i32.mul))
