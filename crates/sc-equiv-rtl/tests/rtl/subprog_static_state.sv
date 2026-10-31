// A static variable that a call reads before it writes keeps its value between calls: state
// that the inlining does not model.
module subprog_static_state (
    input  logic       en,
    output logic [3:0] y
);
  function logic [3:0] count(input logic e);
    logic [3:0] c;
    if (e) c = c + 4'd1;
    return c;
  endfunction
  assign y = count(en);
endmodule
