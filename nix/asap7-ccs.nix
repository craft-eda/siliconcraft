# The ASAP7 7.5-track standard-cell library (asap7sc7p5t), TT corner, current-source (CCS)
# timing, in the three Vt classes R (RVT), L (LVT) and SL (SLVT) of one site.
# Source: The-OpenROAD-Project/asap7sc7p5t_28 at commit
# f970bd3c3292b79ae4d022a3ec80533534614066, the same as `nix/asap7.nix` (BSD-3-Clause, `LICENSE`
# of the repository, copied into the output). Only the TT `_ccs_` Liberty archives of each class
# (AO, INVBUF, OA, SEQ, SIMPLE) are fetched, about 180 MB compressed; the `_ccsn_` and `_ccsa_`
# flavours, the other corners and the NLDM files are not. A separate package keeps `SC_ASAP7`
# small. The `_ccs_` files carry the NLDM tables of the `_nldm_` files of `nix/asap7.nix` too.
# The output holds the 15 Liberty files (unpacked, unmodified) and `LICENSE`.
# `SC_ASAP7_CCS` points at it.
{ fetchurl, runCommand, _7zz }:
let
  base = "https://raw.githubusercontent.com/The-OpenROAD-Project/asap7sc7p5t_28/f970bd3c3292b79ae4d022a3ec80533534614066";
  lib = name: hash: fetchurl {
    url = "${base}/LIB/CCS/${name}.lib.7z";
    inherit hash;
  };
  libs = [
    (lib "asap7sc7p5t_AO_RVT_TT_ccs_211120" "sha256-X09JVq8NTFGhEFcsK5ySWVY9r6J4RpWy8I1Hjy14JDE=")
    (lib "asap7sc7p5t_INVBUF_RVT_TT_ccs_220122" "sha256-geID8JeO19mYkOCIHQGL0keM1tg/fmp+dKZsb5l8Dec=")
    (lib "asap7sc7p5t_OA_RVT_TT_ccs_211120" "sha256-J6wJXjUiGJktEI5JFjC5h+ZxuSQYy9GaO5M9H98dv+E=")
    (lib "asap7sc7p5t_SEQ_RVT_TT_ccs_220123" "sha256-e3o+/b6yhaAuNVMr2XZWkVbUYXUjVrsEunmfHjsUga8=")
    (lib "asap7sc7p5t_SIMPLE_RVT_TT_ccs_211120" "sha256-EQLZQ5WBKCky6yjU964BXIWRsdN9hBgoz4lZr2ZWIwI=")
    (lib "asap7sc7p5t_AO_LVT_TT_ccs_211120" "sha256-76lUhayJaW3f61ZiTXB+5yhwKW7UuywdsLVgoG5dZQ4=")
    (lib "asap7sc7p5t_INVBUF_LVT_TT_ccs_220122" "sha256-3L+HAQD/6HJEP1D3MeWAyEnMXRe8isJGIaJIfFlORTY=")
    (lib "asap7sc7p5t_OA_LVT_TT_ccs_211120" "sha256-D0OG/3fAJP1dGdiI0x24j35XFo3HJpU6SsvgbCBsABU=")
    (lib "asap7sc7p5t_SEQ_LVT_TT_ccs_220123" "sha256-me4g0Diyqj+/GWX/vd0nywwCteYWC3oi5Pr7Em361tk=")
    (lib "asap7sc7p5t_SIMPLE_LVT_TT_ccs_211120" "sha256-fWs3Nd95oC74yxj6uL4568Ah+76dlYu6/OqBWnsx+Mo=")
    (lib "asap7sc7p5t_AO_SLVT_TT_ccs_211120" "sha256-JRJGV5qTNMLHpfG9q/GCFE2Agpp761xxdQ1vqHyPpaM=")
    (lib "asap7sc7p5t_INVBUF_SLVT_TT_ccs_220122" "sha256-fR17OhewsdCsCVd8lrtsLp6ncRKOnvVFpL6d29Ktzg0=")
    (lib "asap7sc7p5t_OA_SLVT_TT_ccs_211120" "sha256-cyiWx6DUbIvt3RWsPacZz+D0qvtNsBHM72JyeU/t9SM=")
    (lib "asap7sc7p5t_SEQ_SLVT_TT_ccs_220123" "sha256-CHFynqF0+gzGQPwTRagNmf3k8Qp5vbo9Pwnpc65fwzM=")
    (lib "asap7sc7p5t_SIMPLE_SLVT_TT_ccs_211120" "sha256-YZBm2E3h10bm+SdEUsxkNGlLZIoZK5GAzCaMPMn4ydI=")
  ];
  licence = fetchurl {
    url = "${base}/LICENSE";
    hash = "sha256-b2JE/dcrhlCvRT9ZYtAdzpR+b810o5GkDi74Ywaamlk=";
  };
in
runCommand "asap7sc7p5t-tt-ccs" { nativeBuildInputs = [ _7zz ]; } ''
  mkdir -p $out
  for a in ${builtins.concatStringsSep " " libs}; do
    7zz e -bd -o$out "$a"
  done
  cp ${licence} $out/LICENSE
  chmod 0444 $out/*
''
