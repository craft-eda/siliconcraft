# RUN: word(sroa)
# MUTATE: sroa.swap_rows
# MUTATE: sroa.drop_keep
# MUTATE: sroa.drop_tag
# MUTATE: sroa.drop_anchor
sc.word 1
dp_region #0 "p"
module "top" {
  %0 = input "clk" : i1
  %1 = input "we" : i1
  %2 = input "a" : i2
  %3 = input "d" : i3
  %4 = reg "m[0:3][2:0]" %0, %6 en %1 keep : !array<4 x i3> #0
  %5 = input "ra" : i2
  %6 = array_inject %4, %2, %3 : !array<4 x i3> #0
  %7 = array_get %4, %5 : i3 #0 anchor 0
  output "o" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: dp_region #0 "p"
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "we" : i1
# CHECK-NEXT:   %2 = input "a" : i2
# CHECK-NEXT:   %3 = input "d" : i3
# CHECK-NEXT:   %4 = input "ra" : i2
# CHECK-NEXT:   output "o" %22
# CHECK-NEXT:   %5 = reg "m[0][2:0]" %0, %11 en %1 keep : i3 #0
# CHECK-NEXT:   %6 = reg "m[1][2:0]" %0, %14 en %1 keep : i3 #0
# CHECK-NEXT:   %7 = reg "m[2][2:0]" %0, %17 en %1 keep : i3 #0
# CHECK-NEXT:   %8 = reg "m[3][2:0]" %0, %20 en %1 keep : i3 #0
# CHECK-NEXT:   %9 = const 0x0 : i2
# CHECK-NEXT:   %10 = icmp eq %2, %9 : i1 #0
# CHECK-NEXT:   %11 = mux %10, %3, %5 : i3 #0
# CHECK-NEXT:   %12 = const 0x1 : i2
# CHECK-NEXT:   %13 = icmp eq %2, %12 : i1 #0
# CHECK-NEXT:   %14 = mux %13, %3, %6 : i3 #0
# CHECK-NEXT:   %15 = const 0x2 : i2
# CHECK-NEXT:   %16 = icmp eq %2, %15 : i1 #0
# CHECK-NEXT:   %17 = mux %16, %3, %7 : i3 #0
# CHECK-NEXT:   %18 = const 0x3 : i2
# CHECK-NEXT:   %19 = icmp eq %2, %18 : i1 #0
# CHECK-NEXT:   %20 = mux %19, %3, %8 : i3 #0
# CHECK-NEXT:   %21 = array_create %5, %6, %7, %8 : !array<4 x i3> #0
# CHECK-NEXT:   %22 = array_get %21, %4 : i3 #0 anchor 0
# CHECK-NEXT: }
