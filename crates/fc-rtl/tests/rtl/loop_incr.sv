module loop_incr (input logic [3:0] a, output logic [3:0] p, output logic [3:0] q);
  always_comb begin
    p = a;
    p++;
    ++p;
  end
  always_comb begin
    q = a;
    q--;
  end
endmodule
