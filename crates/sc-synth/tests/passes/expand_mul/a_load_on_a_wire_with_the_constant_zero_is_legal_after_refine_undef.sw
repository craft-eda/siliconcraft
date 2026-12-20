# RUN: word(expand_mul)
sc.word 1
library "pad" {
  %0 = input "P" : i1
}
module "top" {
  %0 = input "a" : i4
  %1 = const 0x2 : i4
  %2 = mul %0, %1 : i4
  %3 = const 0x0 : i1
  inst "pad" "u" (%3)
  output "y" %2
  inout "io" : i1
  attach "io" port "io" 0..1, load "u" "P" 0..1
}
# CHECK: sc.word 1
# CHECK: shl %0
