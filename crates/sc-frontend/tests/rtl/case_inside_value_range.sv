// Value ranges in case inside and in the inside operator: constant bounds, `$` bounds,
// signed operands, an empty range, and ranges that cover every value of the selector.
module case_inside_value_range (
    input  logic [3:0]        a,
    input  logic signed [3:0] s,
    input  bit [3:0]          b,
    output logic [1:0]        cls,
    output logic [1:0]        open_lo,
    output logic [1:0]        open_hi,
    output logic [1:0]        neg,
    output logic [1:0]        mixed,
    output logic [1:0]        full,
    output logic              in_open,
    output logic              in_signed
);
  always_comb begin
    case (a) inside
      [4'd0 : 4'd3], 4'd9: cls = 2'd1;
      [4'd4 : 4'd7]: cls = 2'd2;
      [4'd12 : 4'd8]: cls = 2'd3;
      default: cls = 2'd0;
    endcase
  end

  always_comb begin
    case (a) inside
      [$ : 4'd2]: open_lo = 2'd1;
      [4'd3 : 4'd4]: open_lo = 2'd2;
      default: open_lo = 2'd0;
    endcase
  end

  always_comb begin
    case (a) inside
      [4'd13 : $]: open_hi = 2'd1;
      4'd5, [4'd6 : 4'd7]: open_hi = 2'd2;
      default: open_hi = 2'd0;
    endcase
  end

  always_comb begin
    case (s) inside
      [-4'sd8 : -4'sd4]: neg = 2'd1;
      [-4'sd3 : 4'sd0]: neg = 2'd2;
      [$ : 4'sd5]: neg = 2'd3;
      default: neg = 2'd0;
    endcase
  end

  // One unsigned item makes the selector and every item unsigned (IEEE 1800-2023 12.5, page
  // 321), so the range [-2:2] is [14:2], which is empty, and only 9 matches.
  always_comb begin
    case (s) inside
      [-4'sd2 : 4'sd2]: mixed = 2'd1;
      4'd9: mixed = 2'd2;
      default: mixed = 2'd0;
    endcase
  end

  // The ranges cover every value of a two-state selector, so there is no latch.
  always_comb begin
    case (b) inside
      [4'd0 : 4'd7]: full = 2'd1;
      [4'd8 : 4'd15]: full = 2'd2;
    endcase
  end

  assign in_open = a inside {[$ : 4'd1], [4'd14 : $]};
  assign in_signed = s inside {[-4'sd2 : 4'sd2]};
endmodule
