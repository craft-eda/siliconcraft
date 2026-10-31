// A plain case with a constant selector that has x or z bits compares by case equality (IEEE
// 1800-2023 12.5): an item matches only with the same value, x and z bits; with none the
// default is taken. Each case raises a warning.
module case_xz_selector #(
    parameter logic [3:0] Sel = 4'b1x0x,
    parameter logic [3:0] SelZ = 4'b1z00
) (
    input  logic [3:0] sig,
    input  logic [3:0] a,
    input  logic [3:0] b,
    output logic [3:0] y_hit,
    output logic [3:0] y_def,
    output logic [3:0] y_sig,
    output logic [3:0] y_z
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

  // A signal is two-valued: it never equals the unknown selector, so the default is taken.
  always_comb begin
    case (Sel)
      sig: y_sig = a;
      default: y_sig = b;
    endcase
  end

  // Items that differ from the selector in the z bit only (1000), or in x and z (1x00), do not
  // match; the item with the same bits does.
  always_comb begin
    case (SelZ)
      4'b1000: y_z = b;
      4'b1x00: y_z = b;
      4'b1z00: y_z = a;
      default: y_z = b;
    endcase
  end
endmodule
