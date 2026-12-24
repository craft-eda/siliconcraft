// Combinational blocks with nonblocking assignments (IEEE 1800-2023 10.4.2): no block reads a
// variable it writes that way, so the variables settle at the values the block computes.
module comb_nb_val (
  input  logic [3:0] a,
  input  logic [1:0] s,
  output logic [3:0] y,
  output logic [3:0] z,
  output logic [3:0] w,
  output logic [3:0] part
);
  // The last assignment on a path decides.
  always @(a or s) begin
    y <= a;
    case (s)
      2'd0: y <= ~a;
      2'd1: y[1:0] <= 2'b10;
      default: ;
    endcase
  end

  // A blocking temporary and a loop among nonblocking assignments.
  always_comb begin
    logic [3:0] t;
    t = a + 4'd3;
    for (int i = 0; i < 4; i++) z[i] <= t[3-i] ^ s[0];
    t = t ^ 4'h5;
    w <= t;
  end

  // Reads of other bits than those the block writes.
  assign part[3:2] = a[1:0];
  always_comb part[1:0] <= part[3:2] ^ s;
endmodule
