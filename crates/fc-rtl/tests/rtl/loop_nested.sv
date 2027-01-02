module loop_nested (input logic [15:0] a, output logic [3:0] y);
  always_comb begin
    y = '0;
    for (int i = 0; i < 4; i++)
      for (int j = 0; j < 4; j++)
        if (i == j) y[i] = a[i*4 + j];
  end
endmodule
