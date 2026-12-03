# RUN: word(expand_shiftx)
# MUTATE: expand_shiftx.drop_tag
sc.word 1
dp_region #0 "p"
module "top" {
  %0 = input "a" : i8
  %1 = input "s" : i5
  %2 = shiftx %0, %1 : i3 #0 anchor 0
  output "o" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: dp_region #0 "p"
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i8
# CHECK-NEXT:   %1 = input "s" : i5
# CHECK-NEXT:   output "o" %11
# CHECK-NEXT:   %2 = const 0x8 : i5
# CHECK-NEXT:   %3 = icmp ult %1, %2 : i1 #0
# CHECK-NEXT:   %4 = undef : i3 #0 anchor 0 pad 0
# CHECK-NEXT:   %5 = concat %4, %0 : i11 #0
# CHECK-NEXT:   %6 = extract %1, 0 : i3 #0
# CHECK-NEXT:   %7 = zext %6 : i11 #0
# CHECK-NEXT:   %8 = shru %5, %7 : i11 #0
# CHECK-NEXT:   %9 = extract %8, 0 : i3 #0
# CHECK-NEXT:   %10 = undef : i3 #0 anchor 0 high
# CHECK-NEXT:   %11 = mux %3, %9, %10 : i3 #0
# CHECK-NEXT: }
