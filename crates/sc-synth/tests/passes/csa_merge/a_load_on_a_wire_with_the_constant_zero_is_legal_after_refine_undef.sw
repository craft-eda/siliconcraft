# RUN: word(csa_merge)
sc.word 1
library "pad" {
  %0 = input "P" : i1
}
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "c" : i4
  %3 = const 0x0 : i1
  inst "pad" "u" (%3)
  %4 = add %0, %1 : i4
  %5 = add %4, %2 : i4
  output "y" %5
  inout "io" : i1
  attach "io" port "io" 0..1, load "u" "P" 0..1
}
# CHECK: sc.word 1
# CHECK: macc add %0, add %1, add %2 : i4
