# RUN: word(expand_array_get)
# MUTATE: expand_array_get.kill_walk_capped
sc.word 1
module "m" {
  %0 = input "a" : i12
  %1 = input "x" : i2
  %2 = bitcast %0 : !array<3 x i4>
  %3 = const 0x1 : i2
  %4 = add %1, %3 : i2
  %5 = add %4, %3 : i2
  %6 = add %5, %3 : i2
  %7 = add %6, %3 : i2
  %8 = add %7, %3 : i2
  %9 = add %8, %3 : i2
  %10 = add %9, %3 : i2
  %11 = add %10, %3 : i2
  %12 = add %11, %3 : i2
  %13 = add %12, %3 : i2
  %14 = add %13, %3 : i2
  %15 = add %14, %3 : i2
  %16 = add %15, %3 : i2
  %17 = add %16, %3 : i2
  %18 = add %17, %3 : i2
  %19 = add %18, %3 : i2
  %20 = add %19, %3 : i2
  %21 = add %20, %3 : i2
  %22 = add %21, %3 : i2
  %23 = add %22, %3 : i2
  %24 = add %23, %3 : i2
  %25 = add %24, %3 : i2
  %26 = add %25, %3 : i2
  %27 = add %26, %3 : i2
  %28 = add %27, %3 : i2
  %29 = add %28, %3 : i2
  %30 = add %29, %3 : i2
  %31 = add %30, %3 : i2
  %32 = add %31, %3 : i2
  %33 = add %32, %3 : i2
  %34 = add %33, %3 : i2
  %35 = add %34, %3 : i2
  %36 = add %35, %3 : i2
  %37 = add %36, %3 : i2
  %38 = add %37, %3 : i2
  %39 = add %38, %3 : i2
  %40 = add %39, %3 : i2
  %41 = add %40, %3 : i2
  %42 = add %41, %3 : i2
  %43 = add %42, %3 : i2
  %44 = add %43, %3 : i2
  %45 = add %44, %3 : i2
  %46 = add %45, %3 : i2
  %47 = add %46, %3 : i2
  %48 = add %47, %3 : i2
  %49 = add %48, %3 : i2
  %50 = add %49, %3 : i2
  %51 = add %50, %3 : i2
  %52 = add %51, %3 : i2
  %53 = add %52, %3 : i2
  %54 = add %53, %3 : i2
  %55 = add %54, %3 : i2
  %56 = add %55, %3 : i2
  %57 = add %56, %3 : i2
  %58 = add %57, %3 : i2
  %59 = add %58, %3 : i2
  %60 = add %59, %3 : i2
  %61 = add %60, %3 : i2
  %62 = add %61, %3 : i2
  %63 = add %62, %3 : i2
  %64 = add %63, %3 : i2
  %65 = add %64, %3 : i2
  %66 = add %65, %3 : i2
  %67 = add %66, %3 : i2
  %68 = add %67, %3 : i2
  %69 = add %68, %3 : i2
  %70 = add %69, %3 : i2
  %71 = add %70, %3 : i2
  %72 = add %71, %3 : i2
  %73 = add %72, %3 : i2
  %74 = array_get %2, %73 : i4 anchor 0
  output "o" %74
}
# CHECK: sc.word 1
# CHECK-NOT: !array
# CHECK-NOT: bitcast
# CHECK-NOT: array_get
# CHECK: output "o"
