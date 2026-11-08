// A two-state function result returned inside nested ifs on a condition that an x source
// (`1'bx`) reaches: the returns would merge an x into the two-state result (EQV0151).
module subprog_ret_fn_x (
    input  logic [3:0] len,
    input  logic [3:0] lim,
    input  logic       w,
    output logic       y
);
  logic wk;
  assign wk = w ? len[0] : 1'bx;
  function bit f(logic [3:0] l, logic [3:0] m, logic v);
    if (l >= m) begin
      return 1'b1;
    end else begin
      if (v) return 1'b0;
      if (l > 4'd2) return 1'b1;
      return 1'b0;
    end
  endfunction
  assign y = ~f(len, lim, wk);
endmodule
