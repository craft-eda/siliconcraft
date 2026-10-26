// Wildcard case statements, case inside and the inside operator with values and ranges.
module casez_casex_inside (
    input  logic [3:0] a,
    output logic [1:0] z_enc,
    output logic [1:0] x_enc,
    output logic       in_case,
    output logic       in_expr,
    output logic       in_range
);
  always_comb begin
    casez (a)
      4'b1???: z_enc = 2'd3;
      4'b01??: z_enc = 2'd2;
      4'b001?: z_enc = 2'd1;
      default: z_enc = 2'd0;
    endcase
  end

  always_comb begin
    casex (a)
      4'b1xxx: x_enc = 2'd3;
      4'b01xx: x_enc = 2'd2;
      default: x_enc = 2'd0;
    endcase
  end

  always_comb begin
    case (a) inside
      4'b00?0: in_case = 1'b1;
      4'd9, 4'd11: in_case = 1'b1;
      default: in_case = 1'b0;
    endcase
  end

  assign in_expr = a inside {4'd1, 4'd2, 4'd4};
  assign in_range = a inside {[4'd3 : 4'd6], 4'd12};
endmodule
