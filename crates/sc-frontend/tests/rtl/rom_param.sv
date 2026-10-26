// A table in an unpacked localparam, read with a variable index. A constant index folds.
module rom_param (
    input  logic [1:0] idx,
    output logic [7:0] y,
    output logic [7:0] k
);
  localparam logic [7:0] LUT[4] = '{8'h11, 8'h22, 8'h33, 8'h44};
  assign y = LUT[idx];
  assign k = LUT[2];
endmodule
