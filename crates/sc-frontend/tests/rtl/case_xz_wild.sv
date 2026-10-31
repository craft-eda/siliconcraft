// casez, casex and case inside with a selector that has x bits are not the plain case: the
// worker raises no warning and the lowering is the one of a selector that is not a constant.
module case_xz_wild #(
    parameter logic [3:0] Sel = 4'b1x0x
) (
    input  logic [3:0] a,
    input  logic [3:0] b,
    output logic [3:0] y_z,
    output logic [3:0] y_x
);
  always_comb begin
    casez (Sel)
      4'b1x0x: y_z = a;
      default: y_z = b;
    endcase
  end

  always_comb begin
    casex (Sel)
      4'b1x0x: y_x = a;
      default: y_x = b;
    endcase
  end
endmodule
