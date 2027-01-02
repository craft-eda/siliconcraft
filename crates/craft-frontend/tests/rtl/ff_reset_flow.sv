// Reset branches with a blocking temporary that is a module variable, a module-level loop
// variable and a constant `continue`.
module ff_reset_flow (
    input  logic       clk,
    input  logic       rst_n,
    input  logic [3:0] d,
    output logic [3:0] t,
    output logic [3:0] q,
    output logic [3:0] m0,
    output logic [3:0] m1,
    output logic [3:0] m2,
    output logic [3:0] n_o
);
  integer i;
  logic [3:0] m[3];
  logic [3:0] n[4];

  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) begin
      t = 4'd3;
      q <= t;
      for (i = 0; i < 4; i = i + 1) n[i] <= 4'(i);
      for (int k = 0; k < 3; k++) begin
        if (k == 1) continue;
        m[k] <= 4'd9;
      end
    end else begin
      q <= d;
      m[0] <= d;
      m[1] <= d;
      m[2] <= d;
      for (int k = 0; k < 4; k++) n[k] <= d;
    end
  end

  assign m0 = m[0];
  assign m1 = m[1];
  assign m2 = m[2];
  assign n_o = n[3];
endmodule
