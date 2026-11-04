// A case whose selector is a constant runs the first matching item only (IEEE 1800-2023
// 12.5): the other items do not run, so a variable they would leave unassigned is assigned on
// every path that runs.
module case_const_selector (
  input  bit [3:0] a,
  output logic [3:0] y, z, w, v, o, r
);
  localparam bit [1:0] SEL = 2'b10;
  localparam bit [2:0] CZ = 3'b101;
  localparam bit [1:0] NONE = 2'b11;
  // z is assigned in the live item only.
  always_comb begin
    case (SEL)
      2'b00: begin y = 4'd1; z = 4'd1; end
      2'b10: begin y = a; z = ~a; end
      default: y = 4'd3;
    endcase
  end
  // A wildcard item matches.
  always_comb begin
    casez (CZ)
      3'b0??: w = 4'd5;
      3'b1?1: w = a;
      default: w = 4'd6;
    endcase
  end
  // The default is the live arm; the first item assigns v on its own and the default does too.
  always_comb begin
    case (NONE)
      2'b00, 2'b01: v = 4'd1;
      default: v = a + 4'd1;
    endcase
  end
  // The first matching item wins, and a default that is not last runs only when none matches.
  always_comb begin
    casez (SEL)
      default: o = 4'd9;
      2'b1?: o = 4'd1;
      2'b10: o = a;
    endcase
  end
  // A range of `case inside` on a constant selector.
  always_comb begin
    case (SEL) inside
      [2'b00:2'b01]: r = 4'd1;
      [2'b10:2'b11]: r = ~a;
      default: r = 4'd0;
    endcase
  end
endmodule
