// A port of a three-dimensional packed array without enums: the walk for enum facts must visit
// a handful of type nodes, not the product of the dimensions.
module net_facts_deep_leaf (
  input  logic [15:0][15:0][15:0] a_i,
  output logic                    y_o
);
  assign y_o = ^a_i;
endmodule

module net_facts_deep (
  input  logic [15:0][15:0][15:0] a_i,
  output logic                    y_o
);
  net_facts_deep_leaf u_leaf (.a_i(a_i), .y_o(y_o));
endmodule
