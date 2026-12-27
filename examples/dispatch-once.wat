;; One launch, two attempts: the parent returns statuses 0 (accepted), 1 (refused).
;; The timeline shows one child run. Its loop returns 21 to the debugger.
;; Change the initial 6 to 4: the child returns 10, with the same parent statuses.
(module
  (import "c1" "domain_create_checked" (func $create (param i64) (result i64 i32)))
  (func (export "run") (param $launch i64) (result i32 i32)
    (local $first i32) (local $second i32)
    local.get $launch
    call $create
    local.set $first
    drop
    local.get $launch
    call $create
    local.set $second
    drop
    local.get $first
    local.get $second)

  (func (export "child") (result i32)
    (local $n i32) (local $sum i32)
    i32.const 6
    local.set $n
    block $done
      loop $add
        local.get $n
        i32.eqz
        br_if $done
        local.get $sum
        local.get $n
        i32.add
        local.set $sum
        local.get $n
        i32.const 1
        i32.sub
        local.set $n
        br $add
      end
    end
    local.get $sum))
