use super::{MulForm, check_multiplier, multiplier_module, product};

/// Full adders `n^2 - 4n + 3` and half adders `n - 1` of the Dadda tree on the `n` by `n`
/// unsigned array (Dadda 1965), through the one `mul` of the flow. Mutation: a stage rule of
/// `dadda_stage` changed (a half adder at `n = d + 2`) moves both counts.
#[test]
fn the_dadda_tree_of_the_and_array_takes_the_published_counts() {
    for n in [8usize, 16, 24, 32, 53, 64] {
        let b = multiplier_module(MulForm::AndDadda, n, false).unwrap();
        assert_eq!(b.const_in, 0, "no constant input, n = {n}");
        assert_eq!(b.full, n * n - 4 * n + 3, "full adders, n = {n}");
        assert_eq!(b.half, n - 1, "half adders, n = {n}");
    }
}

/// Booth rows: `ceil((n + 1) / 2)` for an unsigned multiplier (read as `n + 1` bit two's
/// complement) and `ceil(n / 2)` for a signed one; radix 8 `ceil((n + 1) / 3)` and
/// `ceil(n / 3)`. The count is the rows that `booth_rows` placed in the matrix, not the formula. Mutation: the row loop bound `div_ceil(radix)` replaced by `/ radix` fails.
#[test]
fn booth_row_counts_are_the_published_digit_counts() {
    for n in [8usize, 16, 24, 32, 53, 64] {
        for signed in [false, true] {
            let k = n + usize::from(!signed);
            let b4 = multiplier_module(MulForm::Booth4, n, signed).unwrap();
            assert_eq!(b4.rows, k.div_ceil(2), "radix 4, n = {n}, signed {signed}");
            if !signed {
                assert_eq!(b4.rows, (n + 1).div_ceil(2));
            }
            let b8 = multiplier_module(MulForm::Booth8, n, signed).unwrap();
            assert_eq!(b8.rows, k.div_ceil(3), "radix 8, n = {n}, signed {signed}");
        }
    }
}

/// Every form, signed and unsigned, equals the integer product on every pattern of up to 16
/// input bits (`n` up to 8). Mutation: a wrong Baugh-Wooley constant, two digit values swapped
/// or the carry-in of a negative row dropped fails it.
#[test]
fn every_form_is_the_integer_product_on_every_pattern_up_to_eight_bits() {
    for form in MulForm::ALL {
        for signed in [false, true] {
            for n in 1..=8usize {
                let b = multiplier_module(form, n, signed).unwrap();
                let seen = check_multiplier(&b, signed, 1).unwrap();
                assert!(seen >= 1 << (2 * n), "{} {n} {signed}: {seen}", form.name());
            }
        }
    }
}

/// The same at the bench widths, on seeded patterns.
#[test]
fn every_form_is_the_integer_product_on_seeded_patterns_at_the_bench_widths() {
    for form in MulForm::ALL {
        for signed in [false, true] {
            for n in [24usize, 32, 53, 64] {
                let b = multiplier_module(form, n, signed).unwrap();
                check_multiplier(&b, signed, 7).unwrap();
            }
        }
    }
}

/// The check can fail: a product with one output complemented is refused with the operands.
#[test]
fn a_wrong_output_is_refused() {
    let mut b = multiplier_module(MulForm::Booth4, 4, true).unwrap();
    b.outs[3] = b.outs[3].not();
    let e = check_multiplier(&b, true, 1).unwrap_err();
    assert!(e.message.contains("output 3"), "{}", e.message);
}

/// The oracle is the plain product, with the operands read as two's complement when signed.
#[test]
fn the_oracle_is_the_integer_product() {
    assert_eq!(product(0xff, 0xff, 8, false), 255 * 255);
    assert_eq!(product(0xff, 0xff, 8, true), 1);
    assert_eq!(product(0x80, 0x80, 8, true), 1 << 14);
    assert_eq!(product(0x80, 0x01, 8, true), 0xff80);
}

/// Radix-8 Booth is a bench row only. Nothing in the flow can reach the forms: the module of the
/// Booth rows is a private child of `multipliers`, so the compiler refuses a use from `lower`.
#[test]
fn radix_8_is_a_bench_row_only() {
    assert!(MulForm::Booth8.bench_only());
    assert!(!MulForm::AndDadda.bench_only() && !MulForm::Booth4.bench_only());
}
