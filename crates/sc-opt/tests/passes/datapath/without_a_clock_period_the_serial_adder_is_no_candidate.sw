# RUN: word(lower),bit(datapath)
# SDC: no_clock.sdc
# MUTATE: datapath.serial_without_period
sc.word 1
module "top" {
  %0 = input "a" : i16
  %1 = input "b" : i16
  %2 = add %0, %1 : i16
  output "y" %2
}
# CHECK: dp_region #0 "top.add0"
# CHECK: // OPT0290: the constraints have no clock period
# CHECK-NOT: -> ripple
