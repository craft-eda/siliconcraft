module comb_vinit (output logic [3:0] y);
  always_comb begin
    logic [3:0] t = 4'd3;
    y = t;
  end
endmodule
