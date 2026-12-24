// A streaming concatenation as the actual of an output argument of a task is refused.
module stream_out_arg (
    input logic [7:0] a,
    output logic [7:0] y
);
  task automatic copy(input logic [7:0] i, output logic [7:0] o);
    o = i;
  endtask
  always_comb copy(a, {<<{y}});
endmodule
