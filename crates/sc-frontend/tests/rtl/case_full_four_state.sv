// A case on a four-state selector whose constant items cover every two-state value, with no
// default: the lowering carries no x or z (a read of x is a don't care), so the selector
// always matches an item and the variable is assigned on every path (IEEE 1800-2023 12.5):
// no latch. `z` nests a second such case with an `if` in an item, the shape of control_mvp
// of fpu_div_sqrt_mvp; `u` leaves a value out and is a latch.
module case_full_four_state (
    input  logic [1:0] s,
    input  logic [1:0] t,
    input  logic       f,
    input  logic [3:0] a,
    input  logic [3:0] b,
    output logic [3:0] y,
    output logic [3:0] z,
    output logic [3:0] u
);
  always_comb begin
    case (s)
      2'b00: y = a;
      2'b01: y = b;
      2'b10: y = a ^ b;
      2'b11: y = a & b;
    endcase
  end

  always_comb begin
    case (s)
      2'b00, 2'b01: begin
        case (t)
          2'd0: z = a;
          2'd1: z = b;
          2'd2: if (f) z = 4'h1; else z = a;
          2'd3: z = 4'h2;
        endcase
      end
      2'b10: z = b;
      2'b11: z = a | b;
    endcase
  end

  always_comb begin
    case (s)
      2'b00: u = a;
      2'b01: u = b;
      2'b10: u = a ^ b;
    endcase
  end
endmodule
