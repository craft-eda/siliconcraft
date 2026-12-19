# RUN: word(mark_array_reads)
sc.word 1
module "top" {
  %0 = input "d0" : i1
  %1 = input "d1" : i1
  %2 = input "d2" : i1
  %3 = input "d3" : i1
  %4 = input "d4" : i1
  %5 = input "d5" : i1
  %6 = input "d6" : i1
  %7 = input "i" : i3
  %8 = const 0x0 : i1
  %9 = const 0x0 : i3
  %10 = icmp eq %7, %9 : i1
  %11 = const 0x1 : i3
  %12 = icmp eq %7, %11 : i1
  %13 = const 0x2 : i3
  %14 = icmp eq %7, %13 : i1
  %15 = const 0x3 : i3
  %16 = icmp eq %7, %15 : i1
  %17 = const 0x4 : i3
  %18 = icmp eq %7, %17 : i1
  %19 = const 0x5 : i3
  %20 = icmp eq %7, %19 : i1
  %21 = const 0x6 : i3
  %22 = icmp eq %7, %21 : i1
  %23 = or %10, %12, %14, %16, %18, %20, %22 : i1
  %24 = not %23 : i1
  %25 = concat %24, %22, %20, %18, %16, %14, %12, %10 : i8
  %26 = onehot_mux %25, %0, %1, %2, %3, %4, %5, %6, %8 : i1
  output "y" %26
}
# CHECK: sc.word 1
# CHECK-NOT: onehot_mux array
