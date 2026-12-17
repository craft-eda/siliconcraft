// A table of 16 rows read with a `case` of constant labels (row 15 reads 0 by default): the same
// read as `table_read_array`, so both carry the array mark and give one netlist.
module table_read_case (
    input  logic [7:0]   d0,
    input  logic [7:0]   d1,
    input  logic [7:0]   d2,
    input  logic [7:0]   d3,
    input  logic [7:0]   d4,
    input  logic [7:0]   d5,
    input  logic [7:0]   d6,
    input  logic [7:0]   d7,
    input  logic [7:0]   d8,
    input  logic [7:0]   d9,
    input  logic [7:0]   d10,
    input  logic [7:0]   d11,
    input  logic [7:0]   d12,
    input  logic [7:0]   d13,
    input  logic [7:0]   d14,
    input  logic [3:0]   idx,
    output logic [7:0]   y
);
  always_comb begin
    case (idx)
      4'd0: y = d0;
      4'd1: y = d1;
      4'd2: y = d2;
      4'd3: y = d3;
      4'd4: y = d4;
      4'd5: y = d5;
      4'd6: y = d6;
      4'd7: y = d7;
      4'd8: y = d8;
      4'd9: y = d9;
      4'd10: y = d10;
      4'd11: y = d11;
      4'd12: y = d12;
      4'd13: y = d13;
      4'd14: y = d14;
      default: y = 8'd0;
    endcase
  end
endmodule
