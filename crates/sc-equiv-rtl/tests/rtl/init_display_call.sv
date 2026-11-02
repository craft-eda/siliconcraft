// The argument of an ignored task calls a user function.
module init_display_call (input logic clk, input logic [3:0] d, output logic [3:0] q);
  function automatic logic [3:0] f(input logic [3:0] x);
    return x;
  endfunction
  always_ff @(posedge clk) begin
    $display("%d", f(d));
    q <= d;
  end
endmodule
