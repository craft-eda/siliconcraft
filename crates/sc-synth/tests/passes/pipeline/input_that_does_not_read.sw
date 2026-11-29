# RUN: word(width_reduce)
# EXPECT-DIAG: WRD0201
sc.word 1
module "top" {
  %0 = input "a" : i4
   output "o0" %0
}
