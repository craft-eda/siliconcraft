# The sv-tests suite (chipsalliance/sv-tests, ISC per file header, `LICENSE`) at the head of
# 2026-10-27, commit db159ad8e9cbbd62036569d240153f753258f640, for the RTL frontend corpus
# (`bench/frontend/sv-tests.tsv`). Only the test chapters and the licence are fetched.
# `SC_SV_TESTS` points at the output, which keeps the repository layout (`tests/chapter-N`).
{ fetchFromGitHub }:
fetchFromGitHub {
  owner = "chipsalliance";
  repo = "sv-tests";
  rev = "db159ad8e9cbbd62036569d240153f753258f640";
  sparseCheckout = [
    "/LICENSE"
    "/tests/chapter-*"
  ];
  nonConeMode = true;
  hash = "sha256-OT8EQANooMhTN8PUKhzv5jq9DhQDWR4rb8LrebifrFI=";
}
