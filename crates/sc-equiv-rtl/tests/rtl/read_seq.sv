// A register with an asynchronous reset, an if and a case (IEEE 1800-2023 9.2.2.4, 12.4, 12.5).
module read_seq (
  input  logic       clk,
  input  logic       rst_n,
  input  logic [1:0] sel,
  input  logic [7:0] d,
  output logic [7:0] q
);
  logic [7:0] n;
  always_comb begin
    case (sel)
      2'd0: n = d;
      2'd1: n = ~d;
      default: n = q;
    endcase
  end
  always_ff @(posedge clk or negedge rst_n)
    if (!rst_n) q <= 8'h00;
    else q <= n;
endmodule
