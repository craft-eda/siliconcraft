// A unique case with one item whose label is not a constant.
module comb_uone (input logic [1:0] s, sl, input logic [3:0] a, output logic [3:0] y);
  always_comb begin
    y = 4'd9;
    unique case (s)
      sl: y = a;
    endcase
  end
endmodule
