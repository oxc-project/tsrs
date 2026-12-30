(module
  ;; Adapt the published tsrs.wasm interface to the generated WIT bindings.
  ;; wasm-merge links both modules against the same linear memory.
  (import "compiler" "memory" (memory 0))
  (import "compiler" "cabi_realloc" (func $realloc (param i32 i32 i32 i32) (result i32)))
  (import "compiler" "compile" (func $compile (param i32 i32) (result i32)))
  (import "tsrs_host" "fs" (func $fs (param i32 i32 i32) (result i32)))
  (import "tsrs_host" "fs_take" (func $take (param i32)))

  (func $allocate (param $size i32) (result i32)
    (if (i32.lt_s (local.get $size) (i32.const 0)) (then unreachable))
    (call $realloc (i32.const 0) (i32.const 0) (i32.const 1) (local.get $size)))

  ;; The canonical response is a variant tag and an aligned byte list.
  ;; The host stages n bytes on success, -1 for a missing path or -2-n on error.
  (func (export "fs") (param $op i32) (param $arg i32) (param $len i32) (param $out i32)
    (local $n i32) (local $ptr i32)
    (local.set $n (call $fs (local.get $op) (local.get $arg) (local.get $len)))
    (if (i32.eq (local.get $n) (i32.const -1)) (then
      (i32.store (local.get $out) (i32.const 1))
      (return)))
    (if (i32.lt_s (local.get $n) (i32.const 0))
      (then
        (i32.store (local.get $out) (i32.const 2))
        (local.set $n (i32.sub (i32.const -2) (local.get $n))))
      (else (i32.store (local.get $out) (i32.const 0))))
    (local.set $ptr (call $allocate (local.get $n)))
    (call $take (local.get $ptr))
    (i32.store offset=4 (local.get $out) (local.get $ptr))
    (i32.store offset=8 (local.get $out) (local.get $n)))

  ;; A compile consumes one input list and returns (status, reply list).
  ;; One request per instance. Keep the reply until instance teardown.
  (global $input (mut i32) (i32.const 0))
  (global $length (mut i32) (i32.const 0))
  (global $reply (mut i32) (i32.const 0))

  (func (export "tsrs_input") (param $len i32) (result i32)
    (if (global.get $input) (then unreachable))
    (global.set $input (call $allocate (local.get $len)))
    (global.set $length (local.get $len))
    (global.get $input))

  (func (export "tsrs_run") (result i32)
    (local $input i32)
    (local.set $input (global.get $input))
    (if (i32.eqz (local.get $input)) (then unreachable))
    (if (i32.eq (local.get $input) (i32.const -1)) (then unreachable))
    ;; Consume the allocation before invoking host code, including on reentry.
    (global.set $input (i32.const -1))
    (global.set $reply (call $compile (local.get $input) (global.get $length)))
    (i32.load (global.get $reply)))

  (func (export "tsrs_output") (result i32)
    (if (result i32) (global.get $reply)
      (then (i32.load offset=4 (global.get $reply)))
      (else (i32.const 1))))
  (func (export "tsrs_output_len") (result i32)
    (if (result i32) (global.get $reply)
      (then (i32.load offset=8 (global.get $reply)))
      (else (i32.const 0))))
)
