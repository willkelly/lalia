;; Developer comparison only: suggest suppressing direct mentions.
;; The diagnostic effect 1 is invalid beside an installed message.
(component
  (core module $guest
    (memory (export "memory") 9)
    (data (i32.const 0) "\18\00\00\00\04\00\00\00"
                        "\1c\00\00\00\04\00\00\00"
                        "\20\00\00\00\03\00\00\00")
    (data (i32.const 24) "\83\80\40\f6" "\83\80\40\01" "\82\80\80")
    (func (export "realloc") (param i32 i32 i32 i32) (result i32) i32.const 40)
    (func (export "reduce") (param i32 i32) (result i32) i32.const 16)
    (func (export "draw") (param $p i32) (param $n i32) (result i32)
      ;; The event ends with the two booleans names-me, answers-me.
      (if (i32.lt_u (local.get $n) (i32.const 16)) (then unreachable))
      (select (i32.const 8) (i32.const 0)
        (i32.eq (i32.load8_u (i32.sub (i32.add (local.get $p) (local.get $n)) (i32.const 2)))
                (i32.const 0xf5)))))
  (core instance $i (instantiate $guest))
  (func (export "reduce") (param "request" (list u8)) (result (list u8))
    (canon lift (core func $i "reduce")
      (memory (core memory $i "memory")) (realloc (core func $i "realloc"))))
  (func (export "draw") (param "request" (list u8)) (result (list u8))
    (canon lift (core func $i "draw")
      (memory (core memory $i "memory")) (realloc (core func $i "realloc")))))
