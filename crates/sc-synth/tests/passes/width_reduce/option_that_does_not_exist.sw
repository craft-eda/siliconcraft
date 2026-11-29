# RUN: word(width_reduce{depth=2})
# EXPECT-DIAG: SYN1504
sc.word 1
module "top" {
  %0 = input "a" : i4
  output "o0" %0
}
