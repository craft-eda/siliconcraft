// Slices of unpacked arrays with constant bounds: reads of ascending and descending
// dimensions, a slice written as a whole, and a slice of a row of a two-dimensional array
// that a computed index picks.
module unpacked_array_slice (
    input  logic [7:0] d0,
    input  logic [7:0] d1,
    input  logic       pick,
    output logic [7:0] up_lo,
    output logic [7:0] up_hi,
    output logic [7:0] dn_lo,
    output logic [7:0] dn_hi,
    output logic [7:0] wr0,
    output logic [7:0] wr1,
    output logic [7:0] wr2,
    output logic [7:0] wr3,
    output logic [7:0] row_a,
    output logic [7:0] row_b
);
  logic [7:0] up   [0:3];
  logic [7:0] dn   [3:0];
  logic [7:0] pair [0:1];
  logic [7:0] dpair[2:1];
  logic [7:0] dst  [0:3];
  logic [7:0] grid [0:1][0:2];
  logic [7:0] mid  [0:1];

  always_comb begin
    up[0] = d0;
    up[1] = d1;
    up[2] = d0 ^ d1;
    up[3] = ~d0;
    dn[3] = d0;
    dn[2] = d1;
    dn[1] = d0 + d1;
    dn[0] = ~d1;
    pair  = up[1:2];
    dpair = dn[3:2];
    up_lo = pair[0];
    up_hi = pair[1];
    dn_lo = dpair[2];
    dn_hi = dpair[1];
  end

  always_comb begin
    dst      = '{default: 8'd0};
    dst[1:2] = pair;
    wr0      = dst[0];
    wr1      = dst[1];
    wr2      = dst[2];
    wr3      = dst[3];
  end

  always_comb begin
    grid[0] = '{d0, d1, d0 ^ d1};
    grid[1] = '{d1, d0, d0 & d1};
    mid     = grid[pick][1:2];
    row_a   = mid[0];
    row_b   = mid[1];
  end
endmodule
