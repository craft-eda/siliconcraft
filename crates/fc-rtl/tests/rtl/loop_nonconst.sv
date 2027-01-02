// The count of a repeat is a signal.
module loop_nonconst (input logic [2:0] n, input logic [7:0] a, output logic [7:0] y);
  always_comb begin
    y = '0;
    repeat (n) y = {y[6:0], a[0]};
  end
endmodule
