// The `return` under a condition writes the result, which is the counter of the loop: its value is
// then not known in the next iteration.
module loop_rt_return_ctl (input logic [3:0] a, input logic [1:0] n, output logic [2:0] k_fn);
  function automatic logic [2:0] result(input logic [3:0] v, input logic [1:0] m);
    for (result = 0; result <= m; result++) if (v[result[1:0]]) return result;
  endfunction
  assign k_fn = result(a, n);
endmodule
