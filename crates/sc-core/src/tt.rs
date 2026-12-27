//! The words of the first six variables of a truth table.

/// The rows where variable `i < 6` is 1, in one word: bit `r` of `ONES[k]` is bit `k` of `r`.
pub const ONES: [u64; 6] = [
    0xAAAA_AAAA_AAAA_AAAA,
    0xCCCC_CCCC_CCCC_CCCC,
    0xF0F0_F0F0_F0F0_F0F0,
    0xFF00_FF00_FF00_FF00,
    0xFFFF_0000_FFFF_0000,
    0xFFFF_FFFF_0000_0000,
];

/// The rows where variable `i < 6` is 0, in one word (the complement of [`ONES`]).
pub const ZEROS: [u64; 6] = [!ONES[0], !ONES[1], !ONES[2], !ONES[3], !ONES[4], !ONES[5]];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_masks_are_the_bits_of_the_row_index() {
        for (k, (one, zero)) in ONES.iter().zip(ZEROS).enumerate() {
            for r in 0..64u32 {
                assert_eq!(one >> r & 1, u64::from(r >> k & 1), "ONES[{k}] row {r}");
                assert_eq!(
                    zero >> r & 1,
                    u64::from(r >> k & 1 == 0),
                    "ZEROS[{k}] row {r}"
                );
            }
        }
        assert_eq!(ZEROS[2], 0x0F0F_0F0F_0F0F_0F0F);
    }
}
