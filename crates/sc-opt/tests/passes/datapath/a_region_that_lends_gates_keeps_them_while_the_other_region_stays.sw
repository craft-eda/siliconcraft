# RUN: word(lower),bit(datapath{force=["top.add0=ripple"],exclude=["top.add1"]})
# SDC: loose.sdc
# MUTATE: datapath.shared_gates_killed
sc.word 1
module "top" {
  %0 = input "a" : i16
  %1 = input "b" : i16
  %2 = input "b2" : i16
  %3 = extract %2, 12 : i4
  %4 = extract %1, 4 : i8
  %5 = extract %2, 0 : i4
  %6 = concat %3, %4, %5 : i16
  %7 = add %0, %1 : i16
  %8 = add %0, %6 : i16
  output "y" %7
  output "y2" %8
}
# CHECK: // region top.add0 width 16 forced: brent_kung -> ripple
# CHECK: // region top.add1 width 16 excluded: brent_kung -> brent_kung
