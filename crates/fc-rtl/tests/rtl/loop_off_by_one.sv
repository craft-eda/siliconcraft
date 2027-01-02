module loop_off_by_one (input logic [7:0] a, output logic [7:0] full, output logic [7:0] less);
  always_comb begin
    full = '0;
    for (int i = 0; i < 4; i++) full[i] = a[i];
  end
  always_comb begin
    less = '0;
    for (int i = 0; i < 3; i++) less[i] = a[i];
  end
endmodule
