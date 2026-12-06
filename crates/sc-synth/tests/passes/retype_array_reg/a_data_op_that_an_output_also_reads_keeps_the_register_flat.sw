# RUN: word(retype_array_reg)
# MUTATE: retype_array_reg.skip_single_reader
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "a" : i2
  %2 = undef : i2 anchor 0
  %3 = reg "q[3:0]" %0, %4 : i4
  %4 = concat %2, %1 : i4
  %5 = extract %3, 0 : i2
  %6 = extract %3, 2 : i2
  %7 = xor %5, %6 : i2
  output "d" %4
  output "o" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "a" : i2
# CHECK-NEXT:   %2 = undef : i2 anchor 0
# CHECK-NEXT:   %3 = reg "q[3:0]" %0, %4 : i4
# CHECK-NEXT:   %4 = concat %2, %1 : i4
# CHECK-NEXT:   %5 = extract %3, 0 : i2
# CHECK-NEXT:   %6 = extract %3, 2 : i2
# CHECK-NEXT:   %7 = xor %5, %6 : i2
# CHECK-NEXT:   output "d" %4
# CHECK-NEXT:   output "o" %7
# CHECK-NEXT: }
