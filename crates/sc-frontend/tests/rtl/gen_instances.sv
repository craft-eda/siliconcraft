// Names of instances in generate blocks: a loop (`g[0].u`), an unnamed loop, a named if-generate,
// an unnamed if-generate and nested named blocks each hold an instance called `u`, so the module
// has several instances with one leaf name. In `g`, the escaped identifier `\a.b ` and the
// instance `b` of the nested block `a` must not both become `g.a.b`.
module gen_instances_leaf (
    input  logic a,
    output logic y
);
  assign y = ~a;
endmodule

module gen_instances (
    input  logic [9:0] d,
    output logic [9:0] y
);
  for (genvar i = 0; i < 2; i++) begin : g
    gen_instances_leaf u (.a(d[i]), .y(y[i]));
  end
  for (genvar j = 0; j < 2; j++) begin
    gen_instances_leaf u (.a(d[2+j]), .y(y[2+j]));
  end
  if (1) begin : cond
    gen_instances_leaf u (.a(d[4]), .y(y[4]));
  end
  if (1) begin
    gen_instances_leaf u (.a(d[5]), .y(y[5]));
  end
  begin : outer
    gen_instances_leaf \a.b (.a(d[6]), .y(y[6]));
    begin : a
      gen_instances_leaf b (.a(d[7]), .y(y[7]));
      begin : deep
        gen_instances_leaf u (.a(d[8]), .y(y[8]));
      end
    end
  end
  gen_instances_leaf top (.a(d[9]), .y(y[9]));
endmodule
