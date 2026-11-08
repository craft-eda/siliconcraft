// Jumps under conditions that are not constants in the other loop forms.
module loop_dyn_forms (
  input  logic       en,
  input  logic [7:0] a,
  input  logic [1:0] s,
  output logic [7:0] y,
  output logic [2:0] w,
  output logic [3:0] f,
  output logic [3:0] d,
  output logic [3:0] r,
  output logic [3:0] n,
  output logic [2:0] t2,
  output logic [3:0] q,
  output logic [3:0] u
);
  // `c` is x when `en` is 0.
  logic [7:0] c;
  assign c = en ? a : 8'bx;
  // A break of the path that has not jumped after a break under a signal: every path has
  // left the loop at i == 2.
  always_comb begin
    y = '0;
    for (int i = 0; i < 8; i++) begin
      if (c[i]) break;
      if (i == 2) break;
      y[i] = 1'b1;
    end
  end
  // The same in a loop without a bound of its own.
  always_comb begin
    logic [2:0] i;
    i = 3'd0;
    while (1) begin
      if (a[i]) break;
      if (i == 3'd4) break;
      i = i + 3'd1;
    end
    w = i;
  end
  // A foreach of two dimensions: the break leaves both (IEEE 1800-2023 12.8).
  logic [1:0][1:0] m;
  assign m = a[3:0];
  always_comb begin
    f = '0;
    foreach (m[k, l]) begin
      if (m[k][l]) break;
      f[2*k+l] = 1'b1;
    end
  end
  always_comb begin
    int i;
    d = '0;
    i = 0;
    do begin
      if (a[i]) break;
      d[i] = 1'b1;
      i++;
    end while (i < 4);
  end
  always_comb begin
    int i;
    r = '0;
    i = 0;
    repeat (4) begin
      if (a[i+4]) break;
      r[i] = 1'b1;
      i++;
    end
  end
  // An inner loop with a break under a signal, run once in each outer iteration.
  always_comb begin
    n = '0;
    for (int o = 0; o < 2; o++) begin
      for (int i = 0; i < 2; i++) begin
        if (a[2*o+i]) break;
        n[2*o+i] = 1'b1;
      end
    end
  end
  // A variable that the outer loop knows, written after a break of the inner loop.
  always_comb begin
    int t;
    t = 0;
    for (int o = 0; o < 2; o++) begin
      for (int i = 0; i < 2; i++) begin
        if (a[i]) break;
        t = t + 1;
      end
    end
    t2 = t[2:0];
  end
  // Two loops in sequence.
  always_comb begin
    q = '0;
    for (int i = 0; i < 2; i++) begin
      if (a[i]) break;
      q[i] = 1'b1;
    end
    for (int i = 2; i < 4; i++) begin
      if (a[i]) break;
      q[i] = 1'b1;
    end
  end
  // A unique case without default holding a break: no match is a violation.
  always_comb begin
    u = '0;
    for (int i = 0; i < 4; i++) begin
      unique case (s)
        2'd0: break;
        2'd1: if (a[i]) break;
      endcase
      u[i] = 1'b1;
    end
  end
endmodule
