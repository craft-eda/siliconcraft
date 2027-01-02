// One leaf twice: the reset port of the first instance is the reset of the design, that of the
// second one is a data input. A register that holds its reset value is a constant only in the
// first instance.
module seq_sweep_leaf (
    input  logic       clk,
    input  logic       rst_n,
    input  logic [3:0] d,
    output logic [3:0] q,
    output logic [3:0] h
);
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) h <= 4'd0;
    else h <= h;
  end
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) q <= 4'd0;
    else q <= d;
  end
endmodule

module seq_sweep_two_resets (
    input  logic       clk,
    input  logic       rst_n,
    input  logic       other,
    input  logic [3:0] d,
    output logic [3:0] q0,
    output logic [3:0] h0,
    output logic [3:0] q1,
    output logic [3:0] h1
);
  seq_sweep_leaf u0 (
      .clk(clk),
      .rst_n(rst_n),
      .d(d),
      .q(q0),
      .h(h0)
  );
  seq_sweep_leaf u1 (
      .clk(clk),
      .rst_n(other),
      .d(d),
      .q(q1),
      .h(h1)
  );
endmodule
