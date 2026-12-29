# RUN: word(lower),bit(datapath)
# SDC: loose.sdc
# MUTATE: datapath.no_serial
sc.word 1
module "top" {
  %0 = input "a" : i16
  %1 = input "b" : i16
  %2 = add %0, %1 : i16
  output "y" %2
}
# CHECK: dp_region #0 "top.add0"
# CHECK: // OPT0289: 1 adder regions are built as serial adders (the least slack one keeps is 94354.5 ps); the slack asked for is 20000.0 ps (0.2 of the longest clock period of 100000.0 ps); 0 regions whose serial adder meets every required time with less slack keep a prefix adder, and 0 whose serial adder saves less than 0.1 of the area
# CHECK: // region top.add0 width 16 chosen: brent_kung -> ripple
# CHECK: // candidates of top.add0: brent_kung tax_l0_f1 tax_l1_f0 tax_l1_f1 tax_l1_f2 min_size_f4 min_size_f8 ripple
