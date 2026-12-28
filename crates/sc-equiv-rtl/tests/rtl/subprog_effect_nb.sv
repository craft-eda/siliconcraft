// A call with a side effect in a block that has nonblocking assignments too.
module subprog_effect_nb (
    input  logic clk,
    input  logic a,
    output logic q
);
  logic t;
  function void set();
    t = ~a;
  endfunction
  always_ff @(posedge clk) begin
    set();
    q <= t;
  end
endmodule
