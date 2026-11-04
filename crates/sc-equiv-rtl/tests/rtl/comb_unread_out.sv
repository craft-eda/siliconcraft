// An output assigned on some paths only is read by the outside.
module comb_unread_out (input logic c, input logic [3:0] a, output logic [3:0] y, output logic [3:0] n);
  always_comb begin
    y = a;
    if (c) n = a;
  end
endmodule
