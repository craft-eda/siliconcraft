// A ROM in an unpacked localparam. A constant index folds in slang; a loop index and a computed
// index reach the exchange as a read of the constant table (IEEE 1800-2023 6.20.2).
module rom_param (
    input  logic [3:0] idx,
    output logic [7:0] y,
    output logic [7:0] k,
    output logic [7:0] s
);
  localparam logic [7:0] ROM[0:15] = '{
      8'h11, 8'h22, 8'h33, 8'h44, 8'h55, 8'h66, 8'h77, 8'h88,
      8'h99, 8'haa, 8'hbb, 8'hcc, 8'hdd, 8'hee, 8'hff, 8'h01
  };
  assign y = ROM[idx];
  assign k = ROM[2];
  always_comb begin
    s = 8'h00;
    for (int i = 0; i < 16; i++) if (i == 5) s = ROM[i];
  end
endmodule
