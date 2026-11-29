# RUN: word(canonicalise)
sc.word 1
module "top" {
  %0 = const 0x3 : i4
  %1 = const 0x5 : i4
  %2 = add %0, %1 : i4
  %3 = mul %0, %1 : i4
  %4 = and %0, %1 : i4
  %5 = icmp ult %0, %1 : i1
  %6 = const 0x0 : i4
  %7 = divu %0, %6 : i4
  output "sum" %2
  output "prod" %3
  output "and" %4
  output "lt" %5
  output "div0" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   output "sum" %3
# CHECK-NEXT:   output "prod" %4
# CHECK-NEXT:   output "and" %5
# CHECK-NEXT:   output "lt" %6
# CHECK-NEXT:   output "div0" %2
# CHECK-NEXT:   %0 = const 0x3 : i4
# CHECK-NEXT:   %1 = const 0x0 : i4
# CHECK-NEXT:   %2 = divu %0, %1 : i4
# CHECK-NEXT:   %3 = const 0x8 : i4
# CHECK-NEXT:   %4 = const 0xf : i4
# CHECK-NEXT:   %5 = const 0x1 : i4
# CHECK-NEXT:   %6 = const 0x1 : i1
# CHECK-NEXT: }
