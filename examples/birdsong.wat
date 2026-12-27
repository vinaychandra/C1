;; Three hours of bird calls: 2, 7, 4 gives 13.
;; Step over each i32.add and watch the stack. Try 0 for the second count: 6.
(module
  (func (export "run") (param $first i32) (param $second i32) (param $third i32) (result i32)
    local.get $first
    local.get $second
    i32.add
    local.get $third
    i32.add))
