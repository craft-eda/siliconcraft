// Forms of write to an element that an array register always took: a computed bit of a constant
// row, a constant select that sticks out of its row, and a computed element of a row of packed
// elements. The first two are one port of a memory (a mask of the bits that are written); the
// last needs a second row level that a port has not, so that array stays an array register.
module mem_write_forms (
    input  logic        clk,
    input  logic [2:0]  j,
    input  logic        b,
    input  logic [3:0]  v,
    input  logic [3:0]  a,
    input  logic [1:0]  e,
    input  logic [7:0]  d,
    input  logic [1:0]  ra,
    input  logic [3:0]  rp,
    output logic [7:0]  q_dyn,
    output logic [7:0]  q_clip,
    output logic [31:0] q_pack
);
  logic [7:0]       m_dyn  [0:3];
  logic [7:0]       m_clip [0:3];
  logic [3:0][7:0]  m_pack [0:15];

  always_ff @(posedge clk) begin
    m_dyn[0][j] <= b;
    m_clip[1][9:4] <= v;
    m_pack[a][e] <= d;
  end

  assign q_dyn = m_dyn[ra];
  assign q_clip = m_clip[ra];
  assign q_pack = m_pack[rp];
endmodule
