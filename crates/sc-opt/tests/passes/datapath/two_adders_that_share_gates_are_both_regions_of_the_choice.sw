# RUN: word(lower),bit(datapath)
# SDC: loose.sdc
# MUTATE: datapath.shared_check_blind
sc.word 1
module "top" {
  %0 = input "a" : i16
  %1 = input "b" : i16
  %2 = input "b2" : i16
  %3 = extract %2, 10 : i6
  %4 = extract %1, 8 : i2
  %5 = extract %2, 0 : i8
  %6 = concat %3, %4, %5 : i16
  %7 = add %0, %1 : i16
  %8 = add %0, %6 : i16
  output "y" %7
  output "y2" %8
}
# CHECK: dp_region #0 "top.add0"
# CHECK: dp_region #1 "top.add1"
# CHECK: // region top.add0 width 16 chosen: brent_kung -> ripple
# CHECK: // region top.add1 width 16 chosen: brent_kung -> ripple
