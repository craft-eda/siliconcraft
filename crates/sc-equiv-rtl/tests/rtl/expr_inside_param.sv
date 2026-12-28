// Selects of a parameter as members of `inside` and as items of a `casez` (IEEE 1800-2023 11.4.13,
// 12.5.1): they are constants (11.2.1), so their x and z bits are wildcards.
module expr_inside_param #(
    parameter logic [2:0][3:0] P = {4'b1?0?, 4'b0110, 4'b10x1}
) (
    input  logic [3:0] a,
    output logic [2:0] y,
    output logic [1:0] w,
    output logic       z
);
  for (genvar i = 0; i < 3; i++) begin : g
    assign y[i] = a inside {P[i]};
  end
  assign w[0] = a[1:0] inside {P[0][1:0], P[2][3:2]};
  assign w[1] = a ==? P[2];
  always_comb
    casez (a)
      P[2]: z = 1'b1;
      default: z = 1'b0;
    endcase
endmodule
