// Registers that hold part of a variable name each bit by its declared index: descending and
// ascending ranges, a lower bound above zero, a two-dimensional packed vector and an unpacked
// array.
module seq_names (
    input  logic            clk,
    input  logic            en,
    input  logic [7:0]      d,
    output logic [7:0]      q,
    output logic [0:7]      qa,
    output logic [11:4]     qb,
    output logic [3:0][7:0] qm,
    output logic [7:0]      mem [0:3]
);
  always_ff @(posedge clk) begin
    q[7:4] <= d[3:0];
    if (en) q[3:0] <= d[7:4];
    qa[0:3] <= d[3:0];
    if (en) qa[4:7] <= d[7:4];
    qb[7:4] <= d[3:0];
    if (en) qb[11:8] <= d[7:4];
    qm[0] <= d;
    qm[1] <= d;
    if (en) qm[2] <= d;
    if (en) qm[3] <= d;
    mem[0] <= d;
    mem[1] <= d;
    if (en) mem[2] <= d;
    if (en) mem[3] <= d;
  end
endmodule
