// Loops that unroll: for, while, do while, repeat and foreach, with break and continue.
module loops (
    input  logic [7:0] a,
    input  logic [7:0] v [0:3],
    output logic [3:0] ones,
    output logic [3:0] first,
    output logic [7:0] sum_while,
    output logic [7:0] sum_do,
    output logic [7:0] rep,
    output logic [9:0] total
);
  always_comb begin
    ones = 4'd0;
    for (int i = 0; i < 8; i++) begin
      if (a[i]) ones = ones + 4'd1;
    end
  end

  always_comb begin
    first = 4'd8;
    for (int i = 7; i >= 0; i--) begin
      if (a[i]) first = i[3:0];
    end
  end

  always_comb begin
    int k;
    sum_while = 8'd0;
    k = 0;
    while (k < 4) begin
      sum_while = sum_while + {7'd0, a[k]};
      k++;
    end
  end

  always_comb begin
    int k;
    sum_do = 8'd0;
    k = 0;
    do begin
      sum_do = sum_do + {7'd0, a[k]};
      k++;
    end while (k < 3);
  end

  always_comb begin
    rep = 8'd1;
    repeat (3) rep = rep << 1;
  end

  always_comb begin
    total = 10'd0;
    foreach (v[j]) total = total + {2'd0, v[j]};
  end
endmodule
