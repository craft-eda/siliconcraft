// Names of instances in generate blocks: a loop (`g[0].u`), an unnamed loop and an if-generate
// each hold an instance called `u`, so the module has several instances with one leaf name.
module gen_instances_leaf (
    input  logic a,
    output logic y
);
  assign y = ~a;
endmodule

module gen_instances (
    input  logic [4:0] a,
    output logic [4:0] y
);
  for (genvar i = 0; i < 2; i++) begin : g
    gen_instances_leaf u (.a(a[i]), .y(y[i]));
  end
  for (genvar j = 0; j < 2; j++) begin
    gen_instances_leaf u (.a(a[2+j]), .y(y[2+j]));
  end
  if (1) begin : cond
    gen_instances_leaf u (.a(a[4]), .y(y[4]));
  end
endmodule
