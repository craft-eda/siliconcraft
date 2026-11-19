# mockturtle (MIT) at a pinned commit of github.com/lsils/mockturtle, the head of 2026-11-19.
# Only the source tree is fetched (the library is header only and carries its own copies of fmt,
# kitty and lorina under `lib/`). `nix/mockturtle-driver` builds a small program from it that
# `cargo xtask oracle logic` runs as a process. Nothing from mockturtle is linked into or
# shipped with the tool.
{ fetchFromGitHub }:
fetchFromGitHub {
  owner = "lsils";
  repo = "mockturtle";
  rev = "a3f817de4005ee6ae12b4dd1ffcf4a4f910691d7";
  hash = "sha256-Qaj6bbb04oYyxayB5YA4njVOJCrvHvnHZ6SCugVMP2A=";
}
