// A break at the end of a nested `if` arm, and the loop variable read after the loop: the form
// of a PMP entry search.
module loop_dyn_nested (
  input  logic [3:0] p,
  input  logic [3:0] m,
  input  logic [3:0] d,
  output logic       y,
  output logic [2:0] idx,
  output logic       hit
);
  always_comb begin
    int i;
    y = 1'b0;
    for (i = 0; i < 4; i++) begin
      if (p[i]) begin
        if (m[i]) begin
          if (d[i]) y = 1'b0;
          else y = 1'b1;
          break;
        end
      end
    end
    idx = i[2:0];
    hit = (i != 4);
  end
endmodule
