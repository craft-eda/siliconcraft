# RUN: word(sroa)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "push" : i1
  %2 = input "wp" : i3
  %3 = input "wd" : i8
  %4 = input "rp" : i3
  %5 = bitcast %13 : !array<5 x i8>
  %6 = zext %4 : i34
  %7 = array_get %5, %6 : i8 anchor 0
  %8 = zext %2 : i34
  %10 = array_inject %5, %8, %3 : !array<5 x i8>
  %11 = bitcast %10 : i40
  %12 = mux %1, %11, %13 : i40
  %13 = reg "mem_q[4:0][7:0]" %0, %12 : i40
  output "q" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "push" : i1
# CHECK-NEXT:   %2 = input "wp" : i3
# CHECK-NEXT:   %3 = input "wd" : i8
# CHECK-NEXT:   %4 = input "rp" : i3
# CHECK-NEXT:   output "q" %31
# CHECK-NEXT:   %5 = zext %4 : i34
# CHECK-NEXT:   %6 = zext %2 : i34
# CHECK-NEXT:   %7 = const 0x4 : i34
# CHECK-NEXT:   %8 = icmp eq %6, %7 : i1
# CHECK-NEXT:   %9 = extract %29, 32 : i8
# CHECK-NEXT:   %10 = mux %8, %3, %9 : i8
# CHECK-NEXT:   %11 = const 0x3 : i34
# CHECK-NEXT:   %12 = icmp eq %6, %11 : i1
# CHECK-NEXT:   %13 = extract %29, 24 : i8
# CHECK-NEXT:   %14 = mux %12, %3, %13 : i8
# CHECK-NEXT:   %15 = const 0x2 : i34
# CHECK-NEXT:   %16 = icmp eq %6, %15 : i1
# CHECK-NEXT:   %17 = extract %29, 16 : i8
# CHECK-NEXT:   %18 = mux %16, %3, %17 : i8
# CHECK-NEXT:   %19 = const 0x1 : i34
# CHECK-NEXT:   %20 = icmp eq %6, %19 : i1
# CHECK-NEXT:   %21 = extract %29, 8 : i8
# CHECK-NEXT:   %22 = mux %20, %3, %21 : i8
# CHECK-NEXT:   %23 = const 0x0 : i34
# CHECK-NEXT:   %24 = icmp eq %6, %23 : i1
# CHECK-NEXT:   %25 = extract %29, 0 : i8
# CHECK-NEXT:   %26 = mux %24, %3, %25 : i8
# CHECK-NEXT:   %27 = concat %10, %14, %18, %22, %26 : i40
# CHECK-NEXT:   %28 = mux %1, %27, %29 : i40
# CHECK-NEXT:   %29 = reg "mem_q[4:0][7:0]" %0, %28 : i40
# CHECK-NEXT:   %30 = array_create %25, %21, %17, %13, %9 : !array<5 x i8>
# CHECK-NEXT:   %31 = array_get %30, %5 : i8 anchor 0
# CHECK-NEXT: }
