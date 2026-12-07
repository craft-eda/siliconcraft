# RUN: word(expand_array_get)
# MUTATE: expand_array_get.kill_walk_capped
sc.word 1
module "m" {
  %0 = input "a" : i12
  %1 = input "x" : i2
  %2 = bitcast %0 : !array<3 x i4>
  %3 = add %1, %1 : i2
  %4 = add %3, %1 : i2
  %5 = add %4, %3 : i2
  %6 = add %5, %4 : i2
  %7 = add %6, %5 : i2
  %8 = add %7, %6 : i2
  %9 = add %8, %7 : i2
  %10 = add %9, %8 : i2
  %11 = add %10, %9 : i2
  %12 = add %11, %10 : i2
  %13 = add %12, %11 : i2
  %14 = add %13, %12 : i2
  %15 = add %14, %13 : i2
  %16 = add %15, %14 : i2
  %17 = add %16, %15 : i2
  %18 = add %17, %16 : i2
  %19 = add %18, %17 : i2
  %20 = add %19, %18 : i2
  %21 = add %20, %19 : i2
  %22 = add %21, %20 : i2
  %23 = add %22, %21 : i2
  %24 = add %23, %22 : i2
  %25 = add %24, %23 : i2
  %26 = add %25, %24 : i2
  %27 = add %26, %25 : i2
  %28 = add %27, %26 : i2
  %29 = add %28, %27 : i2
  %30 = add %29, %28 : i2
  %31 = add %30, %29 : i2
  %32 = add %31, %30 : i2
  %33 = add %32, %31 : i2
  %34 = add %33, %32 : i2
  %35 = add %34, %33 : i2
  %36 = add %35, %34 : i2
  %37 = add %36, %35 : i2
  %38 = add %37, %36 : i2
  %39 = add %38, %37 : i2
  %40 = add %39, %38 : i2
  %41 = add %40, %39 : i2
  %42 = add %41, %40 : i2
  %43 = add %42, %41 : i2
  %44 = add %43, %42 : i2
  %45 = array_get %2, %44 : i4 anchor 0
  output "o" %45
}
# CHECK: sc.word 1
# CHECK-NOT: !array
# CHECK-NOT: bitcast
# CHECK-NOT: array_get
# CHECK: output "o"
