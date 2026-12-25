// The same through a concatenation as a target and an instance.
module tristate_two_state_leaf (
    input  logic [7:0] a,
    output logic [3:0] y4,
    output bit   [3:0] y2
);
  assign {y4, y2} = a;
endmodule

module tristate_two_state_concat (
    input  logic       e,
    input  logic [7:0] a,
    output logic [3:0] y4,
    output bit   [3:0] y2
);
  wire [7:0] pad;
  assign pad = e ? a : 'z;
  tristate_two_state_leaf u (.a(pad), .y4, .y2);
endmodule
