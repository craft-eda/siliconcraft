// A two-state member of a packed struct that has a four-state member (IEEE 1800-2023 7.2.1): the
// struct is four-state, and the member is converted when it is read.
module tristate_two_state_member (
    input  logic       e,
    input  logic [3:0] a,
    output bit   [3:0] y
);
  typedef struct packed {
    logic [3:0] l;
    bit [3:0] b;
  } s_t;
  wire [3:0] pad;
  s_t s;
  assign y = s.b;
  assign pad = e ? a : 'z;
  assign s = {4'd0, pad};
endmodule
