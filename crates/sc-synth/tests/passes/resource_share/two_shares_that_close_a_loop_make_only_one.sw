# RUN: word(resource_share)
# MUTATE: resource_share.no_loop_check
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = input "b" : i3
  %2 = input "c" : i3
  %3 = input "d" : i3
  %4 = input "s" : i1
  %5 = input "g" : i3
  %6 = input "h" : i3
  %7 = const 0x0 : i3
  %8 = divu %0, %1 : i3
  %9 = modu %8, %5 : i3
  %10 = modu %2, %3 : i3
  %11 = divu %10, %6 : i3
  %12 = mux %4, %9, %10 : i3
  %13 = mux %4, %7, %11 : i3
  output "ot" %12
  output "o3" %13
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i3
# CHECK-NEXT:   %1 = input "b" : i3
# CHECK-NEXT:   %2 = input "c" : i3
# CHECK-NEXT:   %3 = input "d" : i3
# CHECK-NEXT:   %4 = input "s" : i1
# CHECK-NEXT:   %5 = input "g" : i3
# CHECK-NEXT:   %6 = input "h" : i3
# CHECK-NEXT:   output "ot" %13
# CHECK-NEXT:   output "o3" %14
# CHECK-NEXT:   %7 = const 0x0 : i3
# CHECK-NEXT:   %8 = modu %2, %3 : i3
# CHECK-NEXT:   %9 = mux %4, %0, %8 : i3
# CHECK-NEXT:   %10 = mux %4, %1, %6 : i3
# CHECK-NEXT:   %11 = divu %9, %10 : i3
# CHECK-NEXT:   %12 = modu %11, %5 : i3
# CHECK-NEXT:   %13 = mux %4, %12, %8 : i3
# CHECK-NEXT:   %14 = mux %4, %7, %11 : i3
# CHECK-NEXT: }
