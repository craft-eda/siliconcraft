# RUN: word(legalize_booth{rows=true, mode="auto"})
# MUTATE: legalize_booth.neg_dropped
# MUTATE: legalize_booth.two_as_one
# MUTATE: legalize_booth.carry_in_unmasked
# MUTATE: legalize_booth.window_shifted
# MUTATE: legalize_booth.keep_old
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = input "b" : i8
  %2 = input "c" : i4
  %3 = sext %0 : i12
  %4 = sext %1 : i12
  %5 = macc add %2 zext, sub %3 mul %4 shl 2 : i12
  output "y" %5
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i8
# CHECK-NEXT:   %1 = input "b" : i8
# CHECK-NEXT:   %2 = input "c" : i4
# CHECK-NEXT:   output "y" %84
# CHECK-NEXT:   %3 = extract %1, 0 : i1
# CHECK-NEXT:   %4 = replicate %3, 10 : i10
# CHECK-NEXT:   %5 = sext %0 : i10
# CHECK-NEXT:   %6 = extract %1, 1 : i1
# CHECK-NEXT:   %7 = replicate %6, 10 : i10
# CHECK-NEXT:   %8 = xor %5, %7 : i10
# CHECK-NEXT:   %9 = and %4, %8 : i10
# CHECK-NEXT:   %10 = not %3 : i1
# CHECK-NEXT:   %11 = and %6, %10 : i1
# CHECK-NEXT:   %12 = replicate %11, 10 : i10
# CHECK-NEXT:   %13 = extract %8, 0 : i9
# CHECK-NEXT:   %14 = concat %13, %6 : i10
# CHECK-NEXT:   %15 = and %12, %14 : i10
# CHECK-NEXT:   %16 = or %9, %15 : i10
# CHECK-NEXT:   %17 = extract %1, 2 : i1
# CHECK-NEXT:   %18 = xor %17, %6 : i1
# CHECK-NEXT:   %19 = replicate %18, 10 : i10
# CHECK-NEXT:   %20 = extract %1, 3 : i1
# CHECK-NEXT:   %21 = replicate %20, 10 : i10
# CHECK-NEXT:   %22 = xor %5, %21 : i10
# CHECK-NEXT:   %23 = and %19, %22 : i10
# CHECK-NEXT:   %24 = not %17 : i1
# CHECK-NEXT:   %25 = and %20, %24 : i1
# CHECK-NEXT:   %26 = not %6 : i1
# CHECK-NEXT:   %27 = and %25, %26 : i1
# CHECK-NEXT:   %28 = not %20 : i1
# CHECK-NEXT:   %29 = and %28, %17 : i1
# CHECK-NEXT:   %30 = and %29, %6 : i1
# CHECK-NEXT:   %31 = or %27, %30 : i1
# CHECK-NEXT:   %32 = replicate %31, 10 : i10
# CHECK-NEXT:   %33 = extract %22, 0 : i9
# CHECK-NEXT:   %34 = concat %33, %20 : i10
# CHECK-NEXT:   %35 = and %32, %34 : i10
# CHECK-NEXT:   %36 = or %23, %35 : i10
# CHECK-NEXT:   %37 = and %17, %6 : i1
# CHECK-NEXT:   %38 = not %37 : i1
# CHECK-NEXT:   %39 = and %20, %38 : i1
# CHECK-NEXT:   %40 = extract %1, 4 : i1
# CHECK-NEXT:   %41 = xor %40, %20 : i1
# CHECK-NEXT:   %42 = replicate %41, 10 : i10
# CHECK-NEXT:   %43 = extract %1, 5 : i1
# CHECK-NEXT:   %44 = replicate %43, 10 : i10
# CHECK-NEXT:   %45 = xor %5, %44 : i10
# CHECK-NEXT:   %46 = and %42, %45 : i10
# CHECK-NEXT:   %47 = not %40 : i1
# CHECK-NEXT:   %48 = and %43, %47 : i1
# CHECK-NEXT:   %49 = and %48, %28 : i1
# CHECK-NEXT:   %50 = not %43 : i1
# CHECK-NEXT:   %51 = and %50, %40 : i1
# CHECK-NEXT:   %52 = and %51, %20 : i1
# CHECK-NEXT:   %53 = or %49, %52 : i1
# CHECK-NEXT:   %54 = replicate %53, 10 : i10
# CHECK-NEXT:   %55 = extract %45, 0 : i9
# CHECK-NEXT:   %56 = concat %55, %43 : i10
# CHECK-NEXT:   %57 = and %54, %56 : i10
# CHECK-NEXT:   %58 = or %46, %57 : i10
# CHECK-NEXT:   %59 = and %40, %20 : i1
# CHECK-NEXT:   %60 = not %59 : i1
# CHECK-NEXT:   %61 = and %43, %60 : i1
# CHECK-NEXT:   %62 = extract %1, 6 : i1
# CHECK-NEXT:   %63 = xor %62, %43 : i1
# CHECK-NEXT:   %64 = replicate %63, 10 : i10
# CHECK-NEXT:   %65 = extract %1, 7 : i1
# CHECK-NEXT:   %66 = replicate %65, 10 : i10
# CHECK-NEXT:   %67 = xor %5, %66 : i10
# CHECK-NEXT:   %68 = and %64, %67 : i10
# CHECK-NEXT:   %69 = not %62 : i1
# CHECK-NEXT:   %70 = and %65, %69 : i1
# CHECK-NEXT:   %71 = and %70, %50 : i1
# CHECK-NEXT:   %72 = not %65 : i1
# CHECK-NEXT:   %73 = and %72, %62 : i1
# CHECK-NEXT:   %74 = and %73, %43 : i1
# CHECK-NEXT:   %75 = or %71, %74 : i1
# CHECK-NEXT:   %76 = replicate %75, 10 : i10
# CHECK-NEXT:   %77 = extract %67, 0 : i9
# CHECK-NEXT:   %78 = concat %77, %65 : i10
# CHECK-NEXT:   %79 = and %76, %78 : i10
# CHECK-NEXT:   %80 = or %68, %79 : i10
# CHECK-NEXT:   %81 = and %62, %43 : i1
# CHECK-NEXT:   %82 = not %81 : i1
# CHECK-NEXT:   %83 = and %65, %82 : i1
# CHECK-NEXT:   %84 = macc add %2 zext, sub %16 sext shl 2, sub %6 zext shl 2, sub %36 sext shl 4, sub %39 zext shl 4, sub %58 sext shl 6, sub %61 zext shl 6, sub %80 sext shl 8, sub %83 zext shl 8 : i12
# CHECK-NEXT: }
