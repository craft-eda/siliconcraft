// Bit, part and indexed part selects, packed arrays, packed and unpacked structs, unpacked
// array elements.
module selects (
    input  logic [15:0]      v,
    input  logic [3:0]       i,
    input  logic [3:0][7:0]  p,
    output logic             bit_c,
    output logic             bit_v,
    output logic [3:0]       part_c,
    output logic [3:0]       up_v,
    output logic [3:0]       down_v,
    output logic [7:0]       byte_sel,
    output logic [5:0]       field_lo,
    output logic [1:0]       field_hi,
    output logic [7:0]       elem
);
  typedef struct packed {
    logic [1:0] hi;
    logic [5:0] lo;
  } pair_t;
  typedef struct {
    logic [7:0] x;
    logic [3:0] y;
  } rec_t;

  pair_t pr;
  rec_t  rc;
  logic [7:0] mem [0:3];

  assign pr = v[7:0];
  assign rc.x = v[15:8];
  assign rc.y = v[3:0];
  assign mem[0] = v[7:0];
  assign mem[1] = v[15:8];
  assign mem[2] = rc.x;
  assign mem[3] = {4'd0, rc.y};

  assign bit_c = v[3];
  assign bit_v = v[i];
  assign part_c = v[7:4];
  assign up_v = v[i+:4];
  assign down_v = v[i-:4];
  assign byte_sel = p[2];
  assign field_lo = pr.lo;
  assign field_hi = pr.hi;
  assign elem = mem[i[1:0]];
endmodule
