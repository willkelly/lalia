;; A second command. Copy the definite CBOR text, without the array or null.
(component
  (core module $echo
    (memory (export "memory") 1)
    (func (export "realloc") (param i32 i32 i32 i32) (result i32) i32.const 2048)
    (data (i32.const 16) "\83\00\64Echo\81")
    (func (export "draw") (param $p i32) (param $length i32) (result i32)
      (memory.copy (i32.const 24) (i32.add (local.get $p) (i32.const 1))
        (i32.sub (local.get $length) (i32.const 2)))
      (i32.store (i32.const 0) (i32.const 16))
      (i32.store (i32.const 4) (i32.add (local.get $length) (i32.const 6)))
      (i32.const 0)))
  (core instance $i (instantiate $echo))
  (func (export "draw") (param "request" (list u8)) (result (list u8))
    (canon lift (core func $i "draw")
      (memory (core memory $i "memory")) (realloc (core func $i "realloc")))))
