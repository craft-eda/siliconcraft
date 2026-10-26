// DPI imports and exports are foreign code: a record each, called or not, task or function.
module dpi (
    input  logic       clk,
    input  logic [7:0] a,
    output logic [7:0] y
);
  import "DPI-C" function int unused_fn(input int x);
  import "DPI-C" function int used_fn(input int x);
  import "DPI-C" task used_task(input int x);
  export "DPI-C" function exported_fn;
  function int exported_fn(input int x);
    return x;
  endfunction
  assign y = a;
  always @(posedge clk) used_task(1);
  logic [31:0] r;
  always_comb r = used_fn(1);
endmodule
