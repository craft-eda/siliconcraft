// A table above the constant size limit of slang (max_constant_size, 8388608 bits). Slang
// reports the error; the worker adds no second error for the read.
module rom_param_big (
    input  logic [18:0] idx,
    output logic [31:0] y
);
  localparam logic [31:0] BIG[0:299999] = '{default: 32'h1};
  assign y = BIG[idx];
endmodule
