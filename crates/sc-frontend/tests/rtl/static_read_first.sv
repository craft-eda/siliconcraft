// A static local of a function read before the call writes it would hold the value of the
// previous call (IEEE 1800-2023 13.3.2): RTL0258.
module static_read_first (
    input  logic [3:0] x,
    output logic [3:0] y
);
  function logic [3:0] acc(input logic [3:0] a);
    logic [3:0] s;
    s = s + a;
    acc = s;
  endfunction

  assign y = acc(x);
endmodule
