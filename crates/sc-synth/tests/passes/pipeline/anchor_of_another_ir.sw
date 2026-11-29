# RUN: bit(remove_unread)
# EXPECT-DIAG: SYN1502
sc.word 1
module "top" {
  %0 = input "a" : i4
  output "o0" %0
}
