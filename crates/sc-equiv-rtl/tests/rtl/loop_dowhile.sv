module loop_dowhile (input logic [3:0] a, output logic [3:0] w);
  always_comb begin
    int k;
    w = a;
    k = 5;
    do begin w = w + 4'd1; k++; end while (k < 3);
  end
endmodule
