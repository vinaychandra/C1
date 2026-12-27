(module
  ;; Keep the first and third lanes of a and the remaining lanes of b.
  (func (export "run") (param $a i32) (param $b i32) (result i32 i32) (local $v v128)
    local.get $a i32x4.splat
    local.get $b i32x4.splat
    v128.const i32x4 -1 0 -1 0
    i32x4.relaxed_laneselect
    local.set $v
    local.get $v i32x4.extract_lane 0
    local.get $v i32x4.extract_lane 1))
