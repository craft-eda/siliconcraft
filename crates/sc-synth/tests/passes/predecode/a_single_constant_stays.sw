# RUN: word(predecode)
sc.word 1
module "top" {
  %0 = input "x" : i4
  %1 = const 0x3 : i4
  %2 = icmp eq %0, %1 : i1
  output "o0" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "x" : i4
# CHECK-NEXT:   %1 = const 0x3 : i4
# CHECK-NEXT:   %2 = icmp eq %0, %1 : i1
# CHECK-NEXT:   output "o0" %2
# CHECK-NEXT: }
