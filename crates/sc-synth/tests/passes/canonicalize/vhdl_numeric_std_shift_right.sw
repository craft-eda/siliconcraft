# RUN: word(canonicalize)
# MUTATE: fold.shift_off
sc.word 1
module "vhdl_shift" {
  %0 = input "a" : i4
  %1 = const 0x1 : i8
  %2 = extract %1, 0 : i4
  %3 = extract %1, 4 : i4
  %4 = or_r %3 : i1
  %5 = shru %0, %2 : i4
  %6 = const 0x0 : i4
  %7 = mux %4, %6, %5 : i4
  output "y" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "vhdl_shift" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   output "y" %3
# CHECK-NEXT:   %1 = const 0x0 : i1
# CHECK-NEXT:   %2 = extract %0, 1 : i3
# CHECK-NEXT:   %3 = concat %1, %2 : i4
# CHECK-NEXT: }
