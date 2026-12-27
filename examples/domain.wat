(module
  (import "c1" "domain_create_checked" (func $create (param i64) (result i64 i32)))
  ;; A successful request consumes the plan. The second attempt returns (0, 1).
  (func (export "run") (param $launch i64) (result i64 i32 i64 i32)
    local.get $launch call $create
    local.get $launch call $create))
