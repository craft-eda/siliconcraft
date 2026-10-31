// A plain case with a constant selector that has x or z bits compares by case equality (IEEE
// 1800-2023 12.5): an item matches only with the same value, x and z bits; with none the
// default is taken. Each case raises a warning.
module case_xz_selector #(
    parameter logic [3:0] Sel = 4'b1x0x
) (
    input  logic [3:0] a,
    input  logic [3:0] b,
    output logic [3:0] y_hit,
    output logic [3:0] y_def
);
  always_comb begin
    case (Sel)
      4'b1100: y_hit = b;
      4'b1x0x: y_hit = a;
      default: y_hit = b;
    endcase
  end

  always_comb begin
    case (Sel)
      4'b1100: y_def = a;
      4'b1x00: y_def = a;
      default: y_def = b;
    endcase
  end
endmodule
