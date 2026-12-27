;; Give a peer the right to create, then give up our own right.
;; Results: grant 0, drop 0, child 0, create status 1 (refused).
(module
  (import "c1" "auth_grant" (func $grant (param i64 i32 i64) (result i32)))
  (import "c1" "auth_drop" (func $drop (param i32 i64) (result i32)))
  (import "c1" "domain_create_checked" (func $create (param i64) (result i64 i32)))
  (func (export "run") (param $launch i64) (param $peer i64) (result i32 i32 i64 i32)
    ;; In this lab, power 1 means create using this particular launch.
    local.get $peer i32.const 1 local.get $launch call $grant
    i32.const 1 local.get $launch call $drop
    local.get $launch call $create))
