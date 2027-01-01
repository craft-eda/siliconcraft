// Bits that a combinational procedure owns but assigns on no path are undriven (IEEE 1800-2023
// 6.8), not a latch. The computed write of `resps` drives the whole variable, its longest static
// prefix (11.5.3), and no path assigns the field `w_ready` (axi_id_serialize of the PULP axi
// package). `idle` is a field of the same kind that only the write of its element
// reads; nothing reads `unread`. The field `two` of `pairs` is
// the same in a two-state type. `start` has an initial value, and its bit 3 is written only in
// an iteration that the loop does not run. Bits 1 and 2 of `mix` have another driver each (an
// assignment and an instance) and bit 3 has none. `hold` is assigned on some path, so it is a
// latch, next to bits that no path assigns.
module comb_unassigned_leaf (
    input  logic a,
    output logic y
);
  assign y = ~a;
endmodule

module comb_unassigned (
    input  logic       sel,
    input  logic       en,
    input  logic [3:0] d,
    output logic [1:0] w_ready,
    output logic [1:0] two,
    output logic [1:0] valid,
    output logic [3:0] first,
    output logic [3:0] mixed,
    output logic [1:0] held,
    output logic       early
);
  typedef struct packed {
    logic w_ready;
    logic idle;
    logic valid;
  } resp_t;
  typedef struct packed {
    bit two;
    bit set;
  } pair_t;
  typedef struct packed {
    logic none;
    logic hold;
  } hold_t;

  resp_t [1:0] resps;
  pair_t [1:0] pairs;
  logic  [3:0] start = 4'b1010;
  logic  [3:0] mix;
  logic        unread;
  hold_t [1:0] h;

  always_comb begin
    for (int i = 0; i < 2; i++) resps[i].valid = 1'b0;
    resps[sel].valid = d[0];
    for (int i = 0; i < 2; i++) pairs[i].set = 1'b0;
    pairs[sel].set = d[1];
    // A read in the procedure itself.
    early = resps[0].w_ready | en;
  end

  always_comb begin
    for (int i = 0; i < 4; i++) begin
      if (i < 3) start[i] = d[i];
    end
    for (int i = 0; i < 2; i++) if (i == 3) begin
      start[3] = d[3];
      unread = d[0];
    end
  end

  always_comb mix[0] = d[0];
  assign mix[1] = d[1];
  comb_unassigned_leaf u_leaf (.a(d[2]), .y(mix[2]));

  always_comb if (en) h[sel].hold = d[3];

  assign w_ready = {resps[1].w_ready, resps[0].w_ready};
  assign two     = {pairs[1].two, pairs[0].two};
  assign valid   = {resps[1].valid, resps[0].valid} ^ {pairs[1].set, pairs[0].set};
  assign first   = start;
  assign mixed   = mix;
  assign held    = {h[1].hold, h[0].hold};
endmodule
