# RUN: word(expand_shiftx)
# MUTATE: expand_shiftx.skip_clean
sc.word 1
module "top" {
  %0 = input "v" : i4
  %1 = input "j" : i2
  %2 = undef : i2 anchor 1
  %3 = undef : i2 anchor 2
  %4 = concat %2, %0, %3 : i8
  %5 = zext %1 : i4
  %6 = const 0x2 : i4
  %7 = add %5, %6 : i4
  %8 = shiftx %4, %7 : i3 anchor 0
  output "z" %8
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "v" : i4
# CHECK-NEXT:   %1 = input "j" : i2
# CHECK-NEXT:   output "z" %17
# CHECK-NEXT:   %2 = undef : i2 anchor 1
# CHECK-NEXT:   %3 = undef : i2 anchor 2
# CHECK-NEXT:   %4 = concat %2, %0, %3 : i8
# CHECK-NEXT:   %5 = extract %1, 1 : i1
# CHECK-NEXT:   %6 = extract %1, 0 : i1
# CHECK-NEXT:   %7 = const 0x0 : i2
# CHECK-NEXT:   %8 = extract %4, 5 : i1
# CHECK-NEXT:   %9 = concat %7, %8 : i3
# CHECK-NEXT:   %10 = const 0x0 : i1
# CHECK-NEXT:   %11 = extract %4, 4 : i2
# CHECK-NEXT:   %12 = concat %10, %11 : i3
# CHECK-NEXT:   %13 = mux %6, %9, %12 : i3
# CHECK-NEXT:   %14 = extract %4, 3 : i3
# CHECK-NEXT:   %15 = extract %4, 2 : i3
# CHECK-NEXT:   %16 = mux %6, %14, %15 : i3
# CHECK-NEXT:   %17 = mux %5, %13, %16 : i3
# CHECK-NEXT: }
