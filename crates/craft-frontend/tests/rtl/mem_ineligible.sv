// Arrays that are no memories: one has an asynchronous reset, one is written whole and one by a
// blocking assignment. Each stays an array register; `m_flat` is written element by element in
// the same process as `m_whole` and is a memory.
module mem_ineligible (
    input  logic       clk,
    input  logic       rst_n,
    input  logic       we,
    input  logic [1:0] addr,
    input  logic [7:0] wdata,
    output logic [7:0] r_async,
    output logic [7:0] r_whole,
    output logic [31:0] r_flat,
    output logic [7:0] r_block
);
  logic [7:0] m_async [0:3];
  logic [7:0] m_whole [0:3];
  logic [7:0] m_flat [0:3];
  logic [7:0] m_block [0:3];

  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) begin
      for (int i = 0; i < 4; i++) m_async[i] <= 8'd0;
    end else if (we) begin
      m_async[addr] <= wdata;
    end
  end

  always_ff @(posedge clk) begin
    if (we) m_whole <= '{wdata, wdata, wdata, wdata};
    else m_flat[addr] <= wdata;
  end

  always @(posedge clk) begin
    m_block[addr] = wdata;
  end

  assign r_async = m_async[addr];
  assign r_whole = m_whole[addr];
  assign r_flat = {m_flat[3], m_flat[2], m_flat[1], m_flat[0]};
  assign r_block = m_block[addr];
endmodule
