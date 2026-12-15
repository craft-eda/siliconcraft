//! `serde_json` reads stored floats exactly, whatever crate set the build.

/// Decimals that `serde_json` reads 1 ulp off without its feature `float_roundtrip`.
const FLOATS: [&str; 4] = [
    "2.1927727222984e-16",
    "5.4668707499237e-16",
    "7.6887233085416e-12",
    "14.14533083142680e-12",
];

#[test]
fn json_floats_read_as_str_parse() {
    for text in FLOATS {
        let expect: f64 = text.parse().unwrap();
        let got: f64 = serde_json::from_str(text).unwrap();
        assert_eq!(got.to_bits(), expect.to_bits(), "{text}");
        let value: serde_json::Value = serde_json::from_str(&format!("[{text}]")).unwrap();
        assert_eq!(
            value[0].as_f64().unwrap().to_bits(),
            expect.to_bits(),
            "{text}"
        );
    }
}
