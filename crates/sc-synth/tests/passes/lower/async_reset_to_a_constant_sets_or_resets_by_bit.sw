# RUN: word(lower{controls=true})
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "rst" : i1
  %2 = input "en" : i1
  %3 = input "d" : i4
  %4 = const 0x5 : i4
  %5 = reg "q[3:0]" %0, %3 en %2 rst async %1, %4 : i4
  output "q" %5
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK:   %8 = dff "q[0]" clk %1 d %4 en %3 async set %2
# CHECK-NEXT:   %9 = dff "q[1]" clk %1 d %5 en %3 async reset %2
# CHECK-NEXT:   %10 = dff "q[2]" clk %1 d %6 en %3 async set %2
# CHECK-NEXT:   %11 = dff "q[3]" clk %1 d %7 en %3 async reset %2
# CHECK: }
