// A loop of a function with a return and a break under conditions that are not constants, and
// a return after the loop.
module subprog_loop_ret_break (
    input  logic [3:0] v,
    input  logic [3:0] w,
    output logic [2:0] y
);
  function automatic logic [2:0] f(input logic [3:0] rv, input logic [3:0] bw);
    for (int i = 0; i < 4; i++) begin
      if (rv[i]) return 3'(i);
      if (bw[i]) break;
    end
    return 3'd7;
  endfunction
  assign y = f(v, w);
endmodule
