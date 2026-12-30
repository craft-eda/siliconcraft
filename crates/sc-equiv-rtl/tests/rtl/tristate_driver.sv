// A three-state driver on an output port. `s` and `n_o` give a netlist more inputs to tie and logic
// of its own.
module tristate_driver (
    input  logic en,
    input  logic d,
    input  logic s,
    output tri   y,
    output logic n_o
);
  assign y = en ? d : 1'bz;
  assign n_o = d & s;
endmodule
