# The ASAP7 platform files of the ISPD 2026 post-placement buffering and sizing contest:
# the 7.5-track standard cells (asap7sc7p5t) in the three Vt flavours L (LVT), R (RVT) and
# SL (SLVT), TT corner, NLDM, and the contest tech LEF (it has the implant layers).
# Source: the contest repository ABKGroup/ISPD26-Contest at commit
# f7b29d242fc7d441f3b4eadc556f40099ccca067, directory `Platform/ASAP7`. Licence:
# BSD-3-Clause (`LICENSE` of the repository, copied into the output; the ASAP7 files carry the
# same BSD-3-Clause text in their headers).
# Not included: the SRAM and fakeram LEF and Liberty files (`sram_asap7_*`, `fakeram_256x64`),
# which carry no licence text, and the OpenROAD scripts of `Platform/ASAP7/util`.
# The output holds, unmodified, the 15 Liberty files (AO, INVBUF, OA, SEQ and SIMPLE in L, R and
# SL), the cell LEF files `asap7sc7p5t_28_{L,R,SL}_1x_220121a.lef`, `asap7_tech_1x_201209.lef`
# and `LICENSE`. `SC_ASAP7_ISPD26` points at it. `SC_ASAP7` (RVT only, from the library
# repository) is a different package.
{ fetchurl, runCommand }:
let
  base = "https://raw.githubusercontent.com/ABKGroup/ISPD26-Contest/f7b29d242fc7d441f3b4eadc556f40099ccca067";
  files = [
    { path = "Platform/ASAP7/lib/asap7sc7p5t_AO_LVT_TT_nldm_211120.lib"; hash = "sha256-ubfE9PZLBostTeEneIvpZrZqC+cz2Z/1bPHpw4lVcFU="; }
    { path = "Platform/ASAP7/lib/asap7sc7p5t_AO_RVT_TT_nldm_211120.lib"; hash = "sha256-sezhCMCirNjQHAXO5truKDRCUDex2arWJdbx3WQPGUA="; }
    { path = "Platform/ASAP7/lib/asap7sc7p5t_AO_SLVT_TT_nldm_211120.lib"; hash = "sha256-8w5vICqJ9CKdK9YS3bEuROeSwNJpqfYzJSMFLVRovQs="; }
    { path = "Platform/ASAP7/lib/asap7sc7p5t_INVBUF_LVT_TT_nldm_220122.lib"; hash = "sha256-5rxrDOPAjllCk5xDBBWDtNg/jv6WRUkV5Gows8R2Z90="; }
    { path = "Platform/ASAP7/lib/asap7sc7p5t_INVBUF_RVT_TT_nldm_220122.lib"; hash = "sha256-1hzur+7EU3FcPi8J1gBSYS8gFX1AJoirl/mbpjcqbDI="; }
    { path = "Platform/ASAP7/lib/asap7sc7p5t_INVBUF_SLVT_TT_nldm_220122.lib"; hash = "sha256-/8JNaRLAIgY2ykIplo1Ee2JmcCDreOuXJy5ksoEK6EY="; }
    { path = "Platform/ASAP7/lib/asap7sc7p5t_OA_LVT_TT_nldm_211120.lib"; hash = "sha256-A5J8HfnhsUrZ8EAUctTNVnn7T2Lzb50ystKy3X1nvGs="; }
    { path = "Platform/ASAP7/lib/asap7sc7p5t_OA_RVT_TT_nldm_211120.lib"; hash = "sha256-ZSnGxyRlzRM9+/sDlSMnqyd0u2qkvoZteP17xsWMn28="; }
    { path = "Platform/ASAP7/lib/asap7sc7p5t_OA_SLVT_TT_nldm_211120.lib"; hash = "sha256-aqNUpKZqgCPe6uVqScs0SUFf7L/5eZqinxYZpIWd1Bo="; }
    { path = "Platform/ASAP7/lib/asap7sc7p5t_SEQ_LVT_TT_nldm_220123.lib"; hash = "sha256-JqXDdv9DkwWbzw803ArQtVuj8d7UuWDoMGOqfo5K6NI="; }
    { path = "Platform/ASAP7/lib/asap7sc7p5t_SEQ_RVT_TT_nldm_220123.lib"; hash = "sha256-V6C0A0hbmevWdpQq9Gc6wIa4bHx1+9w+XAA4UB3SK6M="; }
    { path = "Platform/ASAP7/lib/asap7sc7p5t_SEQ_SLVT_TT_nldm_220123.lib"; hash = "sha256-e9uDp5pJzPkEZsHKMplkJHeLldozkr2yetVsL79XK6g="; }
    { path = "Platform/ASAP7/lib/asap7sc7p5t_SIMPLE_LVT_TT_nldm_211120.lib"; hash = "sha256-33w0q3JP42hCgS6pBYDjak+jZlnBDu5VT8BNX/OwsMY="; }
    { path = "Platform/ASAP7/lib/asap7sc7p5t_SIMPLE_RVT_TT_nldm_211120.lib"; hash = "sha256-+pLmqxSBgQYCgRse6lS8AWo0HxH7UYjXUSwCZZmt8Dg="; }
    { path = "Platform/ASAP7/lib/asap7sc7p5t_SIMPLE_SLVT_TT_nldm_211120.lib"; hash = "sha256-vPfJKoiQJGUj3QuVU2ptHTUtUDnLHiTlOaRbYSFock8="; }
    { path = "Platform/ASAP7/lef/asap7_tech_1x_201209.lef"; hash = "sha256-dpS/T47y+XReRXn0VHiKDPBI6GBTIPMtHYPsVA7UykE="; }
    { path = "Platform/ASAP7/lef/asap7sc7p5t_28_L_1x_220121a.lef"; hash = "sha256-5nh11emWLeNQgJJK9mAdfv2o9PhwCMtfTmVrd0yH1i0="; }
    { path = "Platform/ASAP7/lef/asap7sc7p5t_28_R_1x_220121a.lef"; hash = "sha256-Trc/glcg2V66TaRVx7Lnoo5ETojp2FldE0ks9e7PwNE="; }
    { path = "Platform/ASAP7/lef/asap7sc7p5t_28_SL_1x_220121a.lef"; hash = "sha256-/7uvD7UZ+OAffHnCeGuAO8Gj0gbuHKwSmRCVpwWzkq0="; }
    { path = "LICENSE"; hash = "sha256-GUWcs/CzXWG0Cq2Zk2wDwWahx9v1ppLhI5Bg8eyAHMU="; }
  ];
  fetch = f: fetchurl {
    url = "${base}/${f.path}";
    inherit (f) hash;
    name = baseNameOf f.path;
  };
in
runCommand "asap7-ispd26" { } ''
  mkdir -p $out
  ${builtins.concatStringsSep "\n  " (map (f: "cp ${fetch f} $out/${baseNameOf f.path}") files)}
  chmod 0444 $out/*
''
