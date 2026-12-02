sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = input "b" : i8
  %2 = add %0, %1 : i8
  %3 = extract %2, 0 : i4
  output "y" %3
}
