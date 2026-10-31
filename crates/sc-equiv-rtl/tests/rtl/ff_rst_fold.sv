// Reset values written as constant expressions: a complement of a parameter, a cast that widens,
// arithmetic on parameters and an unsized fill.
module ff_rst_fold #(
    parameter logic [3:0] P = 4'h5
) (
    input  logic       clk,
    input  logic       rst_n,
    input  logic [7:0] d,
    output logic [3:0] n_q,
    output logic [7:0] w_q,
    output logic [3:0] a_q,
    output logic [7:0] z_q
);
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) begin
      n_q <= ~P;
      w_q <= 8'(P);
      a_q <= P + 4'd2;
      z_q <= '0;
    end else begin
      n_q <= d[3:0];
      w_q <= d;
      a_q <= d[3:0];
      z_q <= d;
    end
  end
endmodule
