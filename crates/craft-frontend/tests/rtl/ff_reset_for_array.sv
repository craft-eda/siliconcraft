// Asynchronous reset branches that hold a loop with constant bounds. The loop unrolls, and each
// element resets to the value of its own iteration (IEEE 1800-2023 12.7.1, page 330). The wide
// register checks the integer arithmetic of the index and of the shift above 64 bits.
module ff_reset_for_array (
    input  logic        clk,
    input  logic        rst_n,
    input  logic        en,
    input  logic [7:0]  d,
    output logic [31:0] mem_o,
    output logic [69:0] wide_q,
    output logic [69:0] sh_q
);
  logic [7:0] mem[4];

  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) begin
      for (int i = 0; i < 4; i++) mem[i] <= 8'(i * 3 + 1);
    end else if (en) begin
      for (int i = 0; i < 4; i++) mem[i] <= d + 8'(i);
    end
  end

  assign mem_o = {mem[3], mem[2], mem[1], mem[0]};

  // Bits 64 to 69, and every third bit.
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) begin
      for (int j = 0; j < 70; j++) wide_q[j] <= (j >= 64) || (j % 3 == 0);
    end else begin
      wide_q <= {wide_q[68:0], en};
    end
  end

  // Bits 30 and 65, from a shift of a 70-bit value by 30 and by 65.
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) begin
      automatic logic [69:0] t = '0;
      for (int k = 0; k < 2; k++) t |= 70'd1 << (k * 35 + 30);
      sh_q <= t;
    end else begin
      sh_q <= {sh_q[68:0], en};
    end
  end
endmodule
