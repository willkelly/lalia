;; Mark a message containing the exact UTF-8 substring "film".
(component
  (core module $guest
    (memory (export "memory") 9)
    ;; Result descriptors for no mark, one mark, and [keep=[], free=[]].
    (data (i32.const 0) "\18\00\00\00\04\00\00\00"
                        "\1c\00\00\00\08\00\00\00"
                        "\24\00\00\00\03\00\00\00")
    (data (i32.const 24) "\83\80\40\f6" "\83\81\81\81\81\04\40\f6" "\82\80\80")
    (func (export "realloc") (param i32 i32 i32 i32) (result i32) i32.const 40)
    (func (export "reduce") (param i32 i32) (result i32) i32.const 16)
    (func (export "draw") (param $p i32) (param $n i32) (result i32)
      (local $head i32) (local $start i32)
      ;; The host's beside request ends with [text, names-me, answers-me].
      ;; Skip the fixed prefix and the text length, exclude both booleans.
      (if (i32.gt_u (i32.const 16) (local.get $n)) (then unreachable))
      (local.set $head (i32.load8_u offset=13 (local.get $p)))
      (local.set $start (i32.const 14))
      (if (i32.ge_u (local.get $head) (i32.const 0x78)) (then
        (if (i32.gt_u (local.get $head) (i32.const 0x7a)) (then unreachable))
        (local.set $start (i32.add (local.get $start)
          (i32.shl (i32.const 1) (i32.sub (local.get $head) (i32.const 0x78)))))))
      (local.set $p (i32.add (local.get $p) (local.get $start)))
      (local.set $n (i32.sub (i32.sub (local.get $n) (local.get $start)) (i32.const 2)))
      (block $done
        (loop $scan
          (br_if $done (i32.lt_u (local.get $n) (i32.const 4)))
          (if (i32.eq (i32.load align=1 (local.get $p)) (i32.const 0x6d6c6966))
            (then (return (i32.const 8))))
          (local.set $p (i32.add (local.get $p) (i32.const 1)))
          (local.set $n (i32.sub (local.get $n) (i32.const 1)))
          (br $scan)))
      i32.const 0))
  (core instance $i (instantiate $guest))
  (func (export "reduce") (param "request" (list u8)) (result (list u8))
    (canon lift (core func $i "reduce")
      (memory (core memory $i "memory")) (realloc (core func $i "realloc"))))
  (func (export "draw") (param "request" (list u8)) (result (list u8))
    (canon lift (core func $i "draw")
      (memory (core memory $i "memory")) (realloc (core func $i "realloc")))))
