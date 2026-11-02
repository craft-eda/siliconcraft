// A name used before its declaration while a declaration of the same name exists in an outer
// scope. With `allow_use_before_declare` (`opt_use_before_decl_outer.options.json`) the use
// binds to the later declaration of the module, so `y` is 0, not the 1 of the outer `P`.
localparam logic P = 1'b1;
module opt_use_before_decl_outer (
    output logic y
);
  assign y = P;
  localparam logic P = 1'b0;
endmodule
