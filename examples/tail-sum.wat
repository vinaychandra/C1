;; Add 6 + 5 + ... + 1: run(6) returns 21. Try 0 to skip the additions.
;; Step into return_call in Wasm. The next call reuses the current frame.
(module
  (func (export "run") (param $n i32) (result i32)
    local.get $n
    i32.const 0
    return_call $sum)

  (func $sum (param $n i32) (param $total i32) (result i32)
    local.get $n
    i32.const 0
    i32.le_s
    if
      local.get $total
      return
    end

    ;; Pass n - 1 and total + n to the next iteration.
    local.get $n
    i32.const 1
    i32.sub
    local.get $total
    local.get $n
    i32.add
    return_call $sum))
