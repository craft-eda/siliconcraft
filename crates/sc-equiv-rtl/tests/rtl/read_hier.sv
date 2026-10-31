// A parameterised child, two instances and a generate loop (IEEE 1800-2023 23.3, 27.4).
module read_hier_leaf #(parameter int W = 2) (input logic [W-1:0] x, output logic [W-1:0] y);
  assign y = ~x;
endmodule

module read_hier (input logic [3:0] a, output logic [3:0] b, output logic [1:0] c);
  read_hier_leaf #(.W(4)) u0 (.x(a), .y(b));
  read_hier_leaf u1 (.x(a[1:0]), .y(c));
  for (genvar i = 0; i < 2; i++) begin : g
    wire w = a[i];
  end
endmodule
