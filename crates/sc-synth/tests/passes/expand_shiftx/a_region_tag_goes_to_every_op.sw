# RUN: word(expand_shiftx)
# MUTATE: expand_shiftx.drop_tag
sc.word 1
dp_region #0 "p"
module "top" {
  %0 = input "a" : i8
  %1 = input "s" : i3
  %2 = shiftx %0, %1 : i2 #0 anchor 0
  output "o" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: dp_region #0 "p"
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i8
# CHECK-NEXT:   %1 = input "s" : i3
# CHECK-NEXT:   output "o" %21
# CHECK-NEXT:   %2 = extract %1, 2 : i1 #0
# CHECK-NEXT:   %3 = extract %1, 1 : i1 #0
# CHECK-NEXT:   %4 = extract %1, 0 : i1 #0
# CHECK-NEXT:   %5 = const 0x0 : i1
# CHECK-NEXT:   %6 = extract %0, 7 : i1 #0
# CHECK-NEXT:   %7 = concat %5, %6 : i2 #0
# CHECK-NEXT:   %8 = extract %0, 6 : i2 #0
# CHECK-NEXT:   %9 = mux %4, %7, %8 : i2 #0
# CHECK-NEXT:   %10 = extract %0, 5 : i2 #0
# CHECK-NEXT:   %11 = extract %0, 4 : i2 #0
# CHECK-NEXT:   %12 = mux %4, %10, %11 : i2 #0
# CHECK-NEXT:   %13 = mux %3, %9, %12 : i2 #0
# CHECK-NEXT:   %14 = extract %0, 3 : i2 #0
# CHECK-NEXT:   %15 = extract %0, 2 : i2 #0
# CHECK-NEXT:   %16 = mux %4, %14, %15 : i2 #0
# CHECK-NEXT:   %17 = extract %0, 1 : i2 #0
# CHECK-NEXT:   %18 = extract %0, 0 : i2 #0
# CHECK-NEXT:   %19 = mux %4, %17, %18 : i2 #0
# CHECK-NEXT:   %20 = mux %3, %16, %19 : i2 #0
# CHECK-NEXT:   %21 = mux %2, %13, %20 : i2 #0
# CHECK-NEXT: }
# CHECK-NEXT: // undef: top anchor 0 pad 0 = const 0x0 : i2
