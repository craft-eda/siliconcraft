# RUN: word(predecode)
# MUTATE: predecode.always_split
sc.word 1
module "top" {
  %0 = input "x" : i2
  %1 = const 0x1 : i2
  %2 = icmp eq %0, %1 : i1
  %3 = const 0x2 : i2
  %4 = icmp eq %0, %3 : i1
  output "o0" %2
  output "o1" %4
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "x" : i2
# CHECK-NEXT:   %1 = const 0x1 : i2
# CHECK-NEXT:   %2 = icmp eq %0, %1 : i1
# CHECK-NEXT:   %3 = const 0x2 : i2
# CHECK-NEXT:   %4 = icmp eq %0, %3 : i1
# CHECK-NEXT:   output "o0" %2
# CHECK-NEXT:   output "o1" %4
# CHECK-NEXT: }
