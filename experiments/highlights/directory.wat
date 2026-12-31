;; Installed caller fixture. Return one destination per offered row. The
;; test uses dark mode only when both presence and unread counts are granted.
;; Refuse even a null placeholder when an extra field was withheld.
(component
  (core module $guest
    (memory (export "memory") 1)
    (func (export "realloc") (param i32 i32 i32 i32) (result i32) i32.const 1024)
    (data (i32.const 0) "\10\00\00\00\04\00\00\00\14\00\00\00\03\00\00\00")
    (data (i32.const 16) "\83\80\40\f6\82\80\80")
    (func (export "reduce") (param i32 i32) (result i32) i32.const 8)
    (func (export "draw") (param $p i32) (param $n i32) (result i32)
      (local $end i32) (local $extra i32) (local $count i32)
      (local $out i32) (local $type i32) (local $name i32)
      ;; The empty check view has no names. Only the live view uses
      ;; three 16-bit dimensions.
      (local.set $end (i32.add (local.get $p) (local.get $n)))
      (if (i32.eq (local.get $n) (i32.const 22)) (then (return (i32.const 0))))
      (local.set $extra (i32.eq (i32.load8_u offset=15 (local.get $p)) (i32.const 0xf5)))
      (local.set $count (i32.load8_u offset=21 (local.get $p)))
      (if (i32.gt_u (local.get $count) (i32.const 0x97)) (then unreachable))
      (i32.store16 (i32.const 32) (i32.const 0x8183))
      (i32.store8 (i32.const 34) (local.get $count))
      (local.set $out (i32.const 35))
      (local.set $p (i32.add (local.get $p) (i32.const 22)))
      (loop $row
        (local.set $type (i32.load8_u offset=1 (local.get $p)))
        (if (i32.ne (i32.load8_u (local.get $p))
              (i32.add (i32.const 0x83) (i32.add (local.get $type) (local.get $extra))))
          (then unreachable))
        ;; [[5, source, bytes(16)]], copying no name or detail to the reply.
        (i32.store (local.get $out) (i32.const 0x058381))
        (memory.copy (i32.add (local.get $out) (i32.const 3))
                     (i32.add (local.get $p) (i32.const 1)) (i32.const 18))
        (local.set $out (i32.add (local.get $out) (i32.const 21)))
        ;; This network has short names, boolean archive flags and no unread messages.
        (local.set $name (i32.sub (i32.load8_u offset=19 (local.get $p)) (i32.const 0x60)))
        (if (i32.gt_u (local.get $name) (i32.const 23)) (then unreachable))
        (local.set $p (i32.add (local.get $p) (i32.add (i32.const 20) (local.get $name))))
        (local.set $p (i32.add (local.get $p) (i32.add (local.get $type) (local.get $extra))))
        (local.set $count (i32.sub (local.get $count) (i32.const 1)))
        (br_if $row (i32.gt_u (local.get $count) (i32.const 0x80))))
      (if (i32.ne (i32.add (local.get $p) (i32.const 1)) (local.get $end)) (then unreachable))
      (i32.store16 (local.get $out) (i32.const 0xf640))
      (i32.store (i32.const 24) (i32.const 32))
      (i32.store (i32.const 28) (i32.sub (local.get $out) (i32.const 30)))
      (i32.const 24)))
  (core instance $i (instantiate $guest))
  (func (export "reduce") (param "request" (list u8)) (result (list u8))
    (canon lift (core func $i "reduce")
      (memory (core memory $i "memory")) (realloc (core func $i "realloc"))))
  (func (export "draw") (param "request" (list u8)) (result (list u8))
    (canon lift (core func $i "draw")
      (memory (core memory $i "memory")) (realloc (core func $i "realloc")))))
