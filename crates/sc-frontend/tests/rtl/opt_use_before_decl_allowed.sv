// The source of `opt_use_before_decl` read with `allow_use_before_declare`
// (`opt_use_before_decl_allowed.options.json`).
module opt_use_before_decl_allowed (
    input  logic a,
    output logic y
);
  assign y = w;
  logic w;
  assign w = a;
endmodule
