// An x selector around loops whose two-state control variables are declared in an arm and in
// the default arm.
module comb_two_scope_case (input logic [3:0] a, output logic [3:0] y);
  logic s;
  assign s = 1'bx;
  always_comb begin
    y = '0;
    case (s)
      1'b1: for (int unsigned i = 0; i < 4; i++) y[i] = a[i];
      default: for (int unsigned j = 0; j < 4; j++) y[j] = ~a[j];
    endcase
  end
endmodule
