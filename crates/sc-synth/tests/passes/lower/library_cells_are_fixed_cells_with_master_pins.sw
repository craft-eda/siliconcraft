# RUN: word(lower)
sc.word 1
library "sky130_fd_sc_hd__buf_1" {
  %0 = input "A" : i1
  %1 = output "X" %0 : i1
}
library "sky130_fd_sc_hd__dlclkp_1" {
  %0 = input "CLK" : i1
  %1 = input "GATE" : i1
  %2 = output "GCLK" %0, %1 : i1
}
library "sky130_fd_sc_hd__conb_1" {
  %0 = output "HI" : i1
}
module "top" {
  %0 = input "clk" : i1
  %1 = input "e" : i1
  %2 = input "d" : i1
  %3 = inst "sky130_fd_sc_hd__buf_1" "u_buf" (%0) : i1
  %4 = inst "sky130_fd_sc_hd__dlclkp_1" "icg" (%0, %1) : i1
  %5 = inst "sky130_fd_sc_hd__conb_1" "u_tie" () : i1
  %6 = reg "q" %4, %2 : i1
  output "a" %3
  output "c" %4
  output "tie" %5
  output "q" %6
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK: "u_buf" (0 %1) -> (5)
# CHECK-NEXT: "icg" (0 %1, 1 %2) -> (2)
# CHECK-NEXT: "u_tie" () -> (0)
# CHECK-NEXT:   %7 = dff "q" clk %5 d %3
# CHECK: }
