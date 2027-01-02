// A packed two-dimensional register written one element per generate block, as the fetch FIFO of
// ibex writes its entries, and a vector of which one process writes the low half only.
module ff_elem_names (input logic clk_i, input logic [1:0] en_i, input logic [3:0] d_i,
                      input logic [1:0] l_i, output logic [1:0][3:0] q_o,
                      output logic [3:0] h_o);
  logic [1:0][3:0] q;
  logic [3:0] h;
  for (genvar i = 0; i < 2; i++) begin : g_e
    always_ff @(posedge clk_i) if (en_i[i]) q[i] <= d_i;
  end
  always_ff @(posedge clk_i) h[1:0] <= l_i;
  assign h[3:2] = 2'b10;
  assign q_o = q;
  assign h_o = h;
endmodule
