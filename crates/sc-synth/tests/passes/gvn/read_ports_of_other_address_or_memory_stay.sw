# RUN: word(gvn)
# MUTATE: gvn.read_port_any_address
sc.word 1
module "top" {
  %0 = input "a" : i2
  %1 = input "b" : i2
  %2 = memory "m[0:3][1:0]" : !array<4 x i2>
  %3 = memory "n[0:3][1:0]" : !array<4 x i2>
  %4 = read_port %2, %0 : i2
  %5 = read_port %2, %1 : i2
  %6 = read_port %3, %0 : i2
  output "r0" %4
  output "r1" %5
  output "r2" %6
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i2
# CHECK-NEXT:   %1 = input "b" : i2
# CHECK-NEXT:   %2 = memory "m[0:3][1:0]" : !array<4 x i2>
# CHECK-NEXT:   %3 = memory "n[0:3][1:0]" : !array<4 x i2>
# CHECK-NEXT:   %4 = read_port %2, %0 : i2
# CHECK-NEXT:   %5 = read_port %2, %1 : i2
# CHECK-NEXT:   %6 = read_port %3, %0 : i2
# CHECK-NEXT:   output "r0" %4
# CHECK-NEXT:   output "r1" %5
# CHECK-NEXT:   output "r2" %6
# CHECK-NEXT: }
