// Each array is written twice by the same code: `m_*` is a memory, and `a_*` is read as a whole
// (`s_* = a_*`), so it stays an array register. A test runs both forms on the same inputs and
// compares what they read.
module mem_twin (
    input  logic       clk,
    input  logic [2:0] sel,
    input  logic [1:0] addr,
    input  logic       e1,
    input  logic       e2,
    input  logic       a,
    input  logic       b,
    input  logic [7:0] d,
    input  logic [1:0] raddr,
    input  logic [3:0] j4,
    input  logic [2:0] j,
    input  logic [2:0] v3,
    input  logic [7:0] j8,
    input  logic [4:0] sl,
    input  logic       bb,
    input  logic [63:0] w64,
    output logic [7:0] m_chain,
    output logic [7:0] a_chain,
    output logic [7:0] m_uniq,
    output logic [7:0] a_uniq,
    output logic [7:0] m_two,
    output logic [7:0] a_two,
    output logic [7:0] m_wr,
    output logic [7:0] a_wr,
    output logic [7:0] m_xr,
    output logic [7:0] a_xr
);
  logic [7:0] m_c [0:3];
  logic [7:0] a_c [0:3];
  logic [7:0] s_c [0:3];
  logic [7:0] m_u [0:3];
  logic [7:0] a_u [0:3];
  logic [7:0] s_u [0:3];
  logic [7:0] m_t [0:3];
  logic [7:0] a_t [0:3];
  logic [7:0] s_t [0:3];

  // An else-if chain, then a later write that wins where both write.
  always_ff @(posedge clk) begin
    if (sel == 3'd0) m_c[0] <= d;
    else if (sel == 3'd1) m_c[1] <= d;
    else if (sel == 3'd2) m_c[addr] <= ~d;
    else if (sel == 3'd3) m_c[3] <= d;
    if (e1) m_c[addr] <= d ^ 8'h5a;
  end
  always_ff @(posedge clk) begin
    if (sel == 3'd0) a_c[0] <= d;
    else if (sel == 3'd1) a_c[1] <= d;
    else if (sel == 3'd2) a_c[addr] <= ~d;
    else if (sel == 3'd3) a_c[3] <= d;
    if (e1) a_c[addr] <= d ^ 8'h5a;
  end

  // A `unique case` whose items can hit together (x there).
  always_ff @(posedge clk) begin
    unique case (1'b1)
      a: m_u[0] <= d;
      b: m_u[addr] <= ~d;
      default: ;
    endcase
  end
  always_ff @(posedge clk) begin
    unique case (1'b1)
      a: a_u[0] <= d;
      b: a_u[addr] <= ~d;
      default: ;
    endcase
  end

  // Two processes on one clock, each writing its own elements.
  always @(posedge clk) begin
    if (e1) m_t[0] <= d;
    if (e2) m_t[2] <= ~d;
  end
  always @(posedge clk) begin
    if (e2) m_t[1] <= d ^ 8'h33;
    if (e1 && e2) m_t[3] <= d;
  end
  always @(posedge clk) begin
    if (e1) a_t[0] <= d;
    if (e2) a_t[2] <= ~d;
  end
  always @(posedge clk) begin
    if (e2) a_t[1] <= d ^ 8'h33;
    if (e1 && e2) a_t[3] <= d;
  end

  logic [7:0] m_w [0:3];
  logic [7:0] a_w [0:3];
  logic [7:0] s_w [0:3];
  logic [199:0] m_x [0:3];
  logic [199:0] a_x [0:3];
  logic [199:0] s_x [0:3];
  logic [140:0] w;
  assign w = {w64, w64, w64[12:0]};

  // Writes of some bits of a row: a computed bit (out of range from 8), a computed part that
  // sticks out at the top, a constant part that sticks out, and rows wider than 128 bits.
  always_ff @(posedge clk) begin
    if (e1) m_w[2][j4] <= bb;
    if (e2) m_w[addr][j +: 3] <= v3;
    if (e1 && !e2) m_w[1][9:4] <= d;
    if (e1) m_x[1][150:10] <= w;
    if (e2) m_x[addr][j8] <= bb;
  end
  always_ff @(posedge clk) begin
    if (e1) a_w[2][j4] <= bb;
    if (e2) a_w[addr][j +: 3] <= v3;
    if (e1 && !e2) a_w[1][9:4] <= d;
    if (e1) a_x[1][150:10] <= w;
    if (e2) a_x[addr][j8] <= bb;
  end

  always_comb begin
    s_w = a_w;
    s_x = a_x;
    s_c = a_c;
    s_u = a_u;
    s_t = a_t;
  end

  assign m_chain = m_c[raddr];
  assign a_chain = s_c[raddr];
  assign m_uniq = m_u[raddr];
  assign a_uniq = s_u[raddr];
  assign m_two = m_t[raddr];
  assign a_two = s_t[raddr];
  assign m_wr = m_w[raddr];
  assign a_wr = s_w[raddr];
  assign m_xr = m_x[raddr][{sl, 3'b0} +: 8];
  assign a_xr = s_x[raddr][{sl, 3'b0} +: 8];
endmodule
