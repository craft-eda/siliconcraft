// `?:` over an unpacked struct whose default has defined bits (a member initial value, 7.2.2)
// on a condition an x source reaches: on x, 11.4.11 gives the default, a value neither arm
// holds; the model gives x where the arms differ (owner decision).
module comb_cond_unpacked_def (
    input  logic       c,
    input  logic       d,
    input  logic [3:0] a,
    input  logic [3:0] b,
    output logic [3:0] y
);
  typedef struct {
    logic [3:0] p = 4'h5;
  } i_t;
  i_t ia, ib, io;
  logic k;
  assign k = c / d;
  always_comb begin
    ia.p = a;
    ib.p = b;
  end
  assign io = k ? ia : ib;
  assign y = io.p;
endmodule
