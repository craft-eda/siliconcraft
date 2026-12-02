# RUN: word(gvn)
# MUTATE: gvn.merge_freeze
# MUTATE: gvn.merge_undef
sc.word 1
module "top" {
  %0 = input "a" : i2
  %1 = freeze %0 : i2
  %2 = freeze %0 : i2
  %3 = undef : i2
  %4 = undef : i2
  output "f0" %1
  output "f1" %2
  output "d0" %3
  output "d1" %4
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i2
# CHECK-NEXT:   %1 = freeze %0 : i2
# CHECK-NEXT:   %2 = freeze %0 : i2
# CHECK-NEXT:   %3 = undef : i2
# CHECK-NEXT:   %4 = undef : i2
# CHECK-NEXT:   output "f0" %1
# CHECK-NEXT:   output "f1" %2
# CHECK-NEXT:   output "d0" %3
# CHECK-NEXT:   output "d1" %4
# CHECK-NEXT: }
