(module
  (func (export "run") (param $take i32) (result i32)
    block (result i32)
      i32.const 5
      i32.const 7
      local.get $take
      br_if 0
      i32.add
    end))
