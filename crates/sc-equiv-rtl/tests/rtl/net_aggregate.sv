// The gold of the netlist run test of `?:` over an unpacked array with a condition that may be x:
// `d_i` divides by zero for 0, so the condition is x there.
module net_aggregate (input logic c_i, input logic d_i, input logic [1:0] a_i,
                      input logic [1:0] b_i, output logic [3:0] y_o);
  logic [1:0] a [2];
  logic [1:0] b [2];
  logic [1:0] y [2];
  logic k;
  always_comb begin
    a[0] = a_i;
    a[1] = 2'b01;
    b[0] = b_i;
    b[1] = 2'b01;
  end
  assign k = c_i / d_i;
  assign y = k ? a : b;
  assign y_o = {y[1], y[0]};
endmodule
