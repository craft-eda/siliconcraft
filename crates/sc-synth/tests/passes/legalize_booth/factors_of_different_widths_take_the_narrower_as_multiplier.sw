# RUN: word(legalize_booth{rows=true, mode="auto"})
# MUTATE: legalize_booth.two_as_one
# MUTATE: legalize_booth.keep_old
# MUTATE: legalize_booth.top_digit_dropped
sc.word 1
module "top" {
  %0 = input "a" : i6
  %1 = input "b" : i11
  %2 = macc add %0 mul %1 zext : i17
  output "y" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i6
# CHECK-NEXT:   %1 = input "b" : i11
# CHECK-NEXT:   output "y" %62
# CHECK-NEXT:   %2 = extract %0, 0 : i1
# CHECK-NEXT:   %3 = replicate %2, 13 : i13
# CHECK-NEXT:   %4 = zext %1 : i13
# CHECK-NEXT:   %5 = extract %0, 1 : i1
# CHECK-NEXT:   %6 = replicate %5, 13 : i13
# CHECK-NEXT:   %7 = xor %4, %6 : i13
# CHECK-NEXT:   %8 = and %3, %7 : i13
# CHECK-NEXT:   %9 = not %2 : i1
# CHECK-NEXT:   %10 = and %5, %9 : i1
# CHECK-NEXT:   %11 = replicate %10, 13 : i13
# CHECK-NEXT:   %12 = extract %7, 0 : i12
# CHECK-NEXT:   %13 = concat %12, %5 : i13
# CHECK-NEXT:   %14 = and %11, %13 : i13
# CHECK-NEXT:   %15 = or %8, %14 : i13
# CHECK-NEXT:   %16 = extract %0, 2 : i1
# CHECK-NEXT:   %17 = xor %16, %5 : i1
# CHECK-NEXT:   %18 = replicate %17, 13 : i13
# CHECK-NEXT:   %19 = extract %0, 3 : i1
# CHECK-NEXT:   %20 = replicate %19, 13 : i13
# CHECK-NEXT:   %21 = xor %4, %20 : i13
# CHECK-NEXT:   %22 = and %18, %21 : i13
# CHECK-NEXT:   %23 = not %16 : i1
# CHECK-NEXT:   %24 = and %19, %23 : i1
# CHECK-NEXT:   %25 = not %5 : i1
# CHECK-NEXT:   %26 = and %24, %25 : i1
# CHECK-NEXT:   %27 = not %19 : i1
# CHECK-NEXT:   %28 = and %27, %16 : i1
# CHECK-NEXT:   %29 = and %28, %5 : i1
# CHECK-NEXT:   %30 = or %26, %29 : i1
# CHECK-NEXT:   %31 = replicate %30, 13 : i13
# CHECK-NEXT:   %32 = extract %21, 0 : i12
# CHECK-NEXT:   %33 = concat %32, %19 : i13
# CHECK-NEXT:   %34 = and %31, %33 : i13
# CHECK-NEXT:   %35 = or %22, %34 : i13
# CHECK-NEXT:   %36 = and %16, %5 : i1
# CHECK-NEXT:   %37 = not %36 : i1
# CHECK-NEXT:   %38 = and %19, %37 : i1
# CHECK-NEXT:   %39 = extract %0, 4 : i1
# CHECK-NEXT:   %40 = xor %39, %19 : i1
# CHECK-NEXT:   %41 = replicate %40, 13 : i13
# CHECK-NEXT:   %42 = extract %0, 5 : i1
# CHECK-NEXT:   %43 = replicate %42, 13 : i13
# CHECK-NEXT:   %44 = xor %4, %43 : i13
# CHECK-NEXT:   %45 = and %41, %44 : i13
# CHECK-NEXT:   %46 = not %39 : i1
# CHECK-NEXT:   %47 = and %42, %46 : i1
# CHECK-NEXT:   %48 = and %47, %27 : i1
# CHECK-NEXT:   %49 = not %42 : i1
# CHECK-NEXT:   %50 = and %49, %39 : i1
# CHECK-NEXT:   %51 = and %50, %19 : i1
# CHECK-NEXT:   %52 = or %48, %51 : i1
# CHECK-NEXT:   %53 = replicate %52, 13 : i13
# CHECK-NEXT:   %54 = extract %44, 0 : i12
# CHECK-NEXT:   %55 = concat %54, %42 : i13
# CHECK-NEXT:   %56 = and %53, %55 : i13
# CHECK-NEXT:   %57 = or %45, %56 : i13
# CHECK-NEXT:   %58 = and %39, %19 : i1
# CHECK-NEXT:   %59 = not %58 : i1
# CHECK-NEXT:   %60 = and %42, %59 : i1
# CHECK-NEXT:   %61 = and %43, %4 : i13
# CHECK-NEXT:   %62 = macc add %15 sext, add %5 zext, add %35 sext shl 2, add %38 zext shl 2, add %57 sext shl 4, add %60 zext shl 4, add %61 sext shl 6 : i17
# CHECK-NEXT: }
