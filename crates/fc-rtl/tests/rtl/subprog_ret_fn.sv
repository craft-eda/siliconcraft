// A two-state function result returned inside nested ifs on a condition the local rule cannot
// show free of x (an instance output), but that no x source reaches: the x reach proves the
// condition never x, so the returns map (13.4.1, 12.4).
module subprog_ret_fn_pass (
    input  logic i,
    output logic o
);
  assign o = i;
endmodule

module subprog_ret_fn (
    input  logic [3:0] len,
    input  logic [3:0] lim,
    input  logic       w,
    output logic       y
);
  logic wk;
  subprog_ret_fn_pass u (
      .i(w),
      .o(wk)
  );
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
