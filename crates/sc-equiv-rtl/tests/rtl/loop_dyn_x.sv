// Jumps under a condition that may be x: `v[0]` is x when `en` is 0. The guard of the later
// statements is then x and merges like an `if` on x.
module loop_dyn_x (
  input  logic       en,
  input  logic [1:0] a,
  output logic [1:0] y,
  output logic [1:0] k4,
  output logic [1:0] k2,
  output logic [1:0] c
);
  logic [1:0] v;
  assign v = {a[1], en ? a[0] : 1'bx};
  always_comb begin
    y = 2'b00;
    for (int i = 0; i < 2; i++) begin
      if (v[i]) begin
        y = (i == 0) ? 2'b01 : 2'b11;
        break;
      end
    end
  end
  // A four-state loop variable read after the loop.
  always_comb begin
    logic [1:0] j;
    for (j = 2'd0; j < 2'd2; j++) if (v[j]) break;
    k4 = j;
  end
  // A two-state loop variable read after the loop.
  always_comb begin
    int i;
    for (i = 0; i < 2; i++) if (v[i]) break;
    k2 = i[1:0];
  end
  always_comb begin
    c = 2'b00;
    for (int i = 0; i < 2; i++) begin
      if (v[i]) continue;
      c[i] = 1'b1;
    end
  end
endmodule
