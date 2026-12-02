# RUN: word(width_reduce)
# MUTATE: facts.mux_known
sc.word 1
module "top" {
  %0 = input "s" : i1
  %1 = const 0x5 : i4
  %2 = const 0x7 : i4
  %3 = mux %0, %1, %2 : i4
  %4 = extract %3, 1 : i1
  output "o" %4
  %5 = extract %3, 0 : i1
  output "p" %5
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "s" : i1
# CHECK-NEXT:   output "o" %4
# CHECK-NEXT:   output "p" %5
# CHECK-NEXT:   %1 = const 0x5 : i4
# CHECK-NEXT:   %2 = const 0x7 : i4
# CHECK-NEXT:   %3 = mux %0, %1, %2 : i4
# CHECK-NEXT:   %4 = extract %3, 1 : i1
# CHECK-NEXT:   %5 = const 0x1 : i1
# CHECK-NEXT: }
