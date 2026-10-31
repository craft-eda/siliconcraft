module loop_nonconst (input logic [2:0] n, input logic [7:0] a, output logic [7:0] y);
  always_comb begin
    int j;
    y = '0;
    j = 0;
    while (j < n) begin y[j] = a[j]; j++; end
  end
endmodule
