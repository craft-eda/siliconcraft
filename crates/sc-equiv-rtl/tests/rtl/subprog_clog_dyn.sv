// $clog2 of an argument that is not a constant at the call.
module subprog_clog_dyn (
    input  logic [3:0] a,
    output logic [3:0] y
);
  function automatic int unsigned lg(input int unsigned v);
    return $clog2(v);
  endfunction
  assign y = 4'(lg(a));
endmodule
