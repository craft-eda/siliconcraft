# slang, the SystemVerilog front end that the slang worker links.
# Release v12.1, commit 42710c788ce76cd08ce2080773e0b8286c428a05 (MIT, `LICENSE`; bundled
# parts under `LICENSES/`, see `REUSE.toml`). nixpkgs carries 12.0, so this overrides the
# source of its `sv-lang` package and reuses its dependency handling. The build takes about
# three minutes.
{ sv-lang, fetchFromGitHub }:
sv-lang.overrideAttrs (old: {
  version = "12.1";
  src = fetchFromGitHub {
    owner = "MikePopoloski";
    repo = "slang";
    rev = "42710c788ce76cd08ce2080773e0b8286c428a05";
    hash = "sha256-8WffLY3IhsCkiYUMfe2aZy1zzOqEBHX4MTMai2dZFI0=";
  };
  patches = (old.patches or [ ]) ++ [ ./slang-instance-array-query.patch ];
})
