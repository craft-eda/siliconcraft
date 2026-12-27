//! The `SplitMix64` finaliser and step (Steele, Lea and Flood, OOPSLA 2014), for the streams of
//! seeded test data, patterns and counter-based generators.

/// The step of the `SplitMix64` state: the golden ratio of 2^64, odd.
pub const GOLDEN: u64 = 0x9E37_79B9_7F4A_7C15;

/// The output function. A caller adds [`GOLDEN`] to its state before it, or not, as its
/// stream always did; [`step`] is the stepping form.
#[must_use]
pub const fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// One step of the generator: `state += GOLDEN`, then `mix(state)`.
pub const fn step(state: &mut u64) -> u64 {
    *state = state.wrapping_add(GOLDEN);
    mix(*state)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The values of the streams as they were before the finaliser had one owner.
    #[test]
    fn the_streams_of_fixed_seeds_are_unchanged() {
        let mut s = 1u64;
        let got: Vec<u64> = (0..8).map(|_| step(&mut s)).collect();
        assert_eq!(
            got,
            [
                0x910A_2DEC_8902_5CC1,
                0xBEEB_8DA1_658E_EC67,
                0xF893_A2EE_FB32_555E,
                0x71C1_8690_EE42_C90B,
                0x71BB_54D8_D101_B5B9,
                0xC34D_0BFF_9015_0280,
                0xE099_EC6C_D736_3CA5,
                0x85E7_BB0F_1227_8575
            ]
        );
        // The pre-added form of the callers that step a copy of their input.
        let got: Vec<u64> = (7..15).map(|mut x| step(&mut x)).collect();
        assert_eq!(
            got,
            [
                0x63CB_E1E4_5932_0DD7,
                0x9E56_51B0_EF95_3636,
                0xAEAF_52FE_BE70_6064,
                0x0887_12BE_8A58_2FCA,
                0x50F5_647D_2380_309D,
                0x943F_F9FC_99DE_8F03,
                0xC4CA_37B7_F8AD_8AFF,
                0x6AA9_D614_35DB_E63E
            ]
        );
    }

    /// The finaliser alone: `mix(0)` is 0.
    #[test]
    fn mix_values_are_fixed() {
        let got: Vec<u64> = (0..8).map(mix).collect();
        assert_eq!(
            got,
            [
                0x0000_0000_0000_0000,
                0x5692_161D_100B_05E5,
                0xDBD2_3897_3A2B_148A,
                0x1E53_5EED_E314_28F0,
                0xB7A4_712C_7456_2914,
                0xB6BF_613D_BEBB_45DC,
                0xD177_0797_7078_336C,
                0x12AE_3023_7B17_DF14
            ]
        );
    }
}
