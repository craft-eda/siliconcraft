// A void function called as a statement: its output arguments are copied out when it returns
// (IEEE 1800-2023 13.4, 13.4.1, 13.5).
module subprog_void #(
    parameter int N = 4
) (
    input  logic [3:0] n,
    input  logic [3:0] o,
    input  logic [3:0] m,
    output logic [3:0] y,
    output logic [3:0] b
);
  function automatic void merge(output logic [3:0] r, output logic [3:0] rb,
                                input logic [3:0] old, input logic [3:0] nw,
                                input logic [3:0] be);
    for (int unsigned i = 0; i < 4; i++) begin
      r[i] = be[i] ? nw[i] : old[i];
    end
    rb = be | old;
  endfunction

  // Only a check of the parameters: a system task, ignored like any other in mapped code.
  function automatic void check();
    if (N != 4) $error("N must be 4");
  endfunction

  always_comb begin
    check();
    y = '0;
    b = '0;
    merge(y, b, o, n, m);
  end
endmodule
