;; A self-contained component implementing highlight.wit. Highlight the
;; exact UTF-8 substring "film", even in a post that doesn't mention me.
(component
  (core module $guest
    (memory (export "memory") 5)
    ;; One input string per fresh instance. Leave room for the result at 0.
    (func (export "realloc") (param i32 i32 i32 i32) (result i32)
      i32.const 8)
    (func (export "filter") (param $p i32) (param $n i32) (param i32 i32) (result i32)
      (block $done
        (loop $scan
          (br_if $done (i32.lt_u (local.get $n) (i32.const 4)))
          (if (i32.eq (i32.load align=1 (local.get $p)) (i32.const 0x6d6c6966))
            (then
              ;; advice.highlight, class.friends (the next byte is zero).
              (i32.store8 (i32.const 0) (i32.const 3))
              (br $done)))
          (local.set $p (i32.add (local.get $p) (i32.const 1)))
          (local.set $n (i32.sub (local.get $n) (i32.const 1)))
          (br $scan)))
      i32.const 0))
  (core instance $i (instantiate $guest))
  (type $c (enum "friends"))
  (export $class "class" (type $c))
  (type $a (variant (case "abstain") (case "suppress") (case "notify")
                    (case "highlight" $class)))
  (export $advice "advice" (type $a))
  (func (export "filter") (param "text" string) (param "names-me" bool)
        (param "answers-me" bool) (result $advice)
    (canon lift (core func $i "filter")
      (memory (core memory $i "memory")) (realloc (core func $i "realloc")))))
