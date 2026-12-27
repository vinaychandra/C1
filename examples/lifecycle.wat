;; Watch the target change from suspended to terminated to released.
(module
  (import "c1" "domain_retire" (func $retire (param i64) (result i32)))
  (import "c1" "context_release" (func $release (param i64) (result i32)))
  (func (export "run") (param $target i64) (param $context i64) (result i32 i32 i32 i32)
    local.get $context call $release  ;; 1: still alive
    local.get $target call $retire    ;; 0: stop the target for good
    local.get $context call $release  ;; 0: free its context
    local.get $context call $release  ;; 1: stale handle
  ))
