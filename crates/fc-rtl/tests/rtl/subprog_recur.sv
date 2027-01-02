// A recursion that no constant bounds.
module subprog_recur (
    input  logic [3:0] a,
    output logic [3:0] y
);
  function automatic logic [3:0] down(input logic [3:0] n);
    if (n == 4'd0) return 4'd0;
    return down(n - 4'd1) + 4'd1;
  endfunction
  assign y = down(a);
endmodule
