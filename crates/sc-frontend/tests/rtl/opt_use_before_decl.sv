// A net read before its declaration. IEEE 1800-2023 requires the declaration first, so slang
// reports an error; `opt_use_before_decl_allowed` reads the same source with
// `allow_use_before_declare`.
module opt_use_before_decl (
    input  logic a,
    output logic y
);
  assign y = w;
  logic w;
  assign w = a;
endmodule
