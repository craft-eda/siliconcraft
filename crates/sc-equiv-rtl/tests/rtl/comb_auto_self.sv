// An automatic local whose initial value reads the variable itself: the variable is fresh on
// each entry (6.21), so the read is early and not the value of the last iteration.
module comb_auto_self (input logic [3:0] a, output logic [3:0] z);
  always_comb begin
    z = '0;
    for (int i = 0; i < 2; i++) begin
      automatic logic [3:0] t = t + a;
      z = t;
    end
  end
endmodule
