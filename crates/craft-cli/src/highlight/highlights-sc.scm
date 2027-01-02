;; Our own captures, appended to highlights.scm (the copy of the query of the grammar crate).
;; They only add what the query of the crate leaves out. Where captures cover the same text the
;; later pattern wins, so these win over the ones of the crate.
;; The built-in types and net types are `type` captures of the query of the crate already; the
;; colour of `type` is set in highlight.rs.

;; The whole based or unsized number is a number. The query of the crate captures only the size
;; (a number) and the base (a delimiter), so `32'd1` showed `32` and nothing else. The bases are
;; listed because the capture of the crate on the same text would clear them.
(integral_number) @number
(unbased_unsized_literal) @number
[(binary_base) (octal_base) (decimal_base) (hex_base)] @number
