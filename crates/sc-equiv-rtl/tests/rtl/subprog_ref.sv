// A ref argument is an alias of the caller's variable.
module subprog_ref (
    input  logic [3:0] a,
    output logic [3:0] y
);
  task automatic t(ref logic [3:0] v);
    v = v + 4'd1;
  endtask
  always_comb begin
    y = a;
    t(y);
  end
endmodule
