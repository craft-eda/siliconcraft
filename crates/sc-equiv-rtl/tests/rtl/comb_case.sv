// case, casez, casex, case inside (IEEE 1800-2023 12.5, 12.5.1).
module comb_case (
  input logic [1:0] s, input logic [3:0] a, b, d,
  output logic [3:0] yc, yz, yx, yi, ycov
);
  always_comb begin
    case (s)
      2'b00: yc = a;
      2'b01: yc = b;
      default: yc = d;
    endcase
  end
  always_comb begin
    casez (s)
      2'b1?: yz = a;
      2'b01: yz = b;
      default: yz = d;
    endcase
  end
  always_comb begin
    casex (s)
      2'bx1: yx = a;
      default: yx = d;
    endcase
  end
  always_comb begin
    case (a) inside
      [4'd1:4'd6]: yi = b;
      4'b1?1?: yi = d;
      default: yi = 4'd0;
    endcase
  end
  // no default, every value covered: no latch
  always_comb begin
    case (s)
      2'b00: ycov = a;
      2'b01: ycov = b;
      2'b10: ycov = d;
      2'b11: ycov = a;
    endcase
  end
endmodule
