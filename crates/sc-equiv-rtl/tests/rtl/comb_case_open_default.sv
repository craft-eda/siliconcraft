// One value of the selector has no item and the `default` is empty: a latch.
module comb_case_open_default (
    input  logic [1:0] t,
    input  logic [3:0] d,
    output logic [3:0] y
);
  always_comb
    unique casez (t)
      2'b1?: y = d;
      2'b01: y = ~d;
      default: begin end
    endcase
endmodule
