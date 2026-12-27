;; Inspect address 0 before creation, in the child, and after the parent resumes.
;; The child starts at 0 and returns 42; the parent still reads and returns 7.
;; Change 42 to 99: only the child result should change.
(module
  (import "c1" "domain_create" (func $create (param i64) (result i64)))
  (memory 1)
  (func (export "run") (param $launch i64) (result i32)
    i32.const 0
    i32.const 7
    i32.store
    local.get $launch
    call $create
    drop
    i32.const 0
    i32.load)

  (func (export "child") (result i32)
    i32.const 0
    i32.const 42
    i32.store
    i32.const 0
    i32.load))
