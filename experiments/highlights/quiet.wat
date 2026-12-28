;; Silence direct mentions. No access to the host's native alert level.
(component
  (core module $guest
    (memory (export "memory") 5)
    (func (export "realloc") (param i32 i32 i32 i32) (result i32)
      i32.const 8)
    (func (export "filter") (param i32 i32 i32 i32) (result i32)
      (i32.store8 (i32.const 0) (local.get 2))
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
