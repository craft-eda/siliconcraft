# RUN: word(canonicalize{undef=false})
sc.word 1
module "top" {
  %0 = input "a" : i2
  %1 = input "b" : i2
  %2 = input "s" : i1
  %3 = undef : i2 anchor 2
  %4 = mux %2, %0, %3 : i2
  %5 = concat %0, %1 : i4
  %6 = concat %5, %4 : i6
  output "o0" %6
}
# CHECK: sc.word 1
# CHECK: undef : i2 anchor 2
# CHECK: concat %0, %1, %
