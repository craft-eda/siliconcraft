# RUN: word(legalize_booth{rows=true, mode="always"})
# MUTATE: legalize_booth.neg_dropped
# MUTATE: legalize_booth.two_as_one
# MUTATE: legalize_booth.carry_in_unmasked
# MUTATE: legalize_booth.sign_positive
# MUTATE: legalize_booth.window_shifted
# MUTATE: legalize_booth.keep_old
# MUTATE: legalize_booth.top_digit_dropped
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = input "b" : i8
  %2 = zext %0 : i16
  %3 = zext %1 : i16
  %4 = mul %2, %3 : i16
  output "y" %4
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i8
# CHECK-NEXT:   %1 = input "b" : i8
# CHECK-NEXT:   output "y" %84
# CHECK-NEXT:   %2 = extract %1, 0 : i1
# CHECK-NEXT:   %3 = replicate %2, 10 : i10
# CHECK-NEXT:   %4 = zext %0 : i10
# CHECK-NEXT:   %5 = extract %1, 1 : i1
# CHECK-NEXT:   %6 = replicate %5, 10 : i10
# CHECK-NEXT:   %7 = xor %4, %6 : i10
# CHECK-NEXT:   %8 = and %3, %7 : i10
# CHECK-NEXT:   %9 = not %2 : i1
# CHECK-NEXT:   %10 = and %5, %9 : i1
# CHECK-NEXT:   %11 = replicate %10, 10 : i10
# CHECK-NEXT:   %12 = extract %7, 0 : i9
# CHECK-NEXT:   %13 = concat %12, %5 : i10
# CHECK-NEXT:   %14 = and %11, %13 : i10
# CHECK-NEXT:   %15 = or %8, %14 : i10
# CHECK-NEXT:   %16 = extract %1, 2 : i1
# CHECK-NEXT:   %17 = xor %16, %5 : i1
# CHECK-NEXT:   %18 = replicate %17, 10 : i10
# CHECK-NEXT:   %19 = extract %1, 3 : i1
# CHECK-NEXT:   %20 = replicate %19, 10 : i10
# CHECK-NEXT:   %21 = xor %4, %20 : i10
# CHECK-NEXT:   %22 = and %18, %21 : i10
# CHECK-NEXT:   %23 = not %16 : i1
# CHECK-NEXT:   %24 = and %19, %23 : i1
# CHECK-NEXT:   %25 = not %5 : i1
# CHECK-NEXT:   %26 = and %24, %25 : i1
# CHECK-NEXT:   %27 = not %19 : i1
# CHECK-NEXT:   %28 = and %27, %16 : i1
# CHECK-NEXT:   %29 = and %28, %5 : i1
# CHECK-NEXT:   %30 = or %26, %29 : i1
# CHECK-NEXT:   %31 = replicate %30, 10 : i10
# CHECK-NEXT:   %32 = extract %21, 0 : i9
# CHECK-NEXT:   %33 = concat %32, %19 : i10
# CHECK-NEXT:   %34 = and %31, %33 : i10
# CHECK-NEXT:   %35 = or %22, %34 : i10
# CHECK-NEXT:   %36 = and %16, %5 : i1
# CHECK-NEXT:   %37 = not %36 : i1
# CHECK-NEXT:   %38 = and %19, %37 : i1
# CHECK-NEXT:   %39 = extract %1, 4 : i1
# CHECK-NEXT:   %40 = xor %39, %19 : i1
# CHECK-NEXT:   %41 = replicate %40, 10 : i10
# CHECK-NEXT:   %42 = extract %1, 5 : i1
# CHECK-NEXT:   %43 = replicate %42, 10 : i10
# CHECK-NEXT:   %44 = xor %4, %43 : i10
# CHECK-NEXT:   %45 = and %41, %44 : i10
# CHECK-NEXT:   %46 = not %39 : i1
# CHECK-NEXT:   %47 = and %42, %46 : i1
# CHECK-NEXT:   %48 = and %47, %27 : i1
# CHECK-NEXT:   %49 = not %42 : i1
# CHECK-NEXT:   %50 = and %49, %39 : i1
# CHECK-NEXT:   %51 = and %50, %19 : i1
# CHECK-NEXT:   %52 = or %48, %51 : i1
# CHECK-NEXT:   %53 = replicate %52, 10 : i10
# CHECK-NEXT:   %54 = extract %44, 0 : i9
# CHECK-NEXT:   %55 = concat %54, %42 : i10
# CHECK-NEXT:   %56 = and %53, %55 : i10
# CHECK-NEXT:   %57 = or %45, %56 : i10
# CHECK-NEXT:   %58 = and %39, %19 : i1
# CHECK-NEXT:   %59 = not %58 : i1
# CHECK-NEXT:   %60 = and %42, %59 : i1
# CHECK-NEXT:   %61 = extract %1, 6 : i1
# CHECK-NEXT:   %62 = xor %61, %42 : i1
# CHECK-NEXT:   %63 = replicate %62, 10 : i10
# CHECK-NEXT:   %64 = extract %1, 7 : i1
# CHECK-NEXT:   %65 = replicate %64, 10 : i10
# CHECK-NEXT:   %66 = xor %4, %65 : i10
# CHECK-NEXT:   %67 = and %63, %66 : i10
# CHECK-NEXT:   %68 = not %61 : i1
# CHECK-NEXT:   %69 = and %64, %68 : i1
# CHECK-NEXT:   %70 = and %69, %49 : i1
# CHECK-NEXT:   %71 = not %64 : i1
# CHECK-NEXT:   %72 = and %71, %61 : i1
# CHECK-NEXT:   %73 = and %72, %42 : i1
# CHECK-NEXT:   %74 = or %70, %73 : i1
# CHECK-NEXT:   %75 = replicate %74, 10 : i10
# CHECK-NEXT:   %76 = extract %66, 0 : i9
# CHECK-NEXT:   %77 = concat %76, %64 : i10
# CHECK-NEXT:   %78 = and %75, %77 : i10
# CHECK-NEXT:   %79 = or %67, %78 : i10
# CHECK-NEXT:   %80 = and %61, %42 : i1
# CHECK-NEXT:   %81 = not %80 : i1
# CHECK-NEXT:   %82 = and %64, %81 : i1
# CHECK-NEXT:   %83 = and %65, %4 : i10
# CHECK-NEXT:   %84 = macc add %15 sext, add %5 zext, add %35 sext shl 2, add %38 zext shl 2, add %57 sext shl 4, add %60 zext shl 4, add %79 sext shl 6, add %82 zext shl 6, add %83 sext shl 8 : i16
# CHECK-NEXT: }
