# RUN: word(retype_array_reg)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "s" : i1
  %2 = input "a" : i8
  %3 = reg "q[7:0]" %0, %6 : i8
  %4 = extract %3, 0 : i4
  %5 = extract %3, 4 : i4
  %6 = mux %1, %2, %7 : i8
  %7 = concat %5, %4 : i8
  output "o" %6
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "s" : i1
# CHECK-NEXT:   %2 = input "a" : i8
# CHECK-NEXT:   %3 = reg "q[7:0]" %0, %6 : i8
# CHECK-NEXT:   %4 = extract %3, 0 : i4
# CHECK-NEXT:   %5 = extract %3, 4 : i4
# CHECK-NEXT:   %6 = mux %1, %2, %7 : i8
# CHECK-NEXT:   %7 = concat %5, %4 : i8
# CHECK-NEXT:   output "o" %6
# CHECK-NEXT: }
