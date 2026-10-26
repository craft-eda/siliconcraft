// A package with a typedef, an enum, a packed struct and a function, imported by name and by
// scope, plus a header found through the include directory.
`include "packages_structs.defs.svh"

package ps_pkg;
  typedef enum logic [1:0] {
    IDLE = 2'd0,
    RUN  = 2'd1,
    DONE = 2'd2
  } state_t;

  typedef struct packed {
    state_t     st;
    logic [5:0] cnt;
  } status_t;

  localparam int LIMIT = 5;

  function automatic logic [5:0] bump(input logic [5:0] c);
    return c + 6'd1;
  endfunction
endpackage

module packages_structs (
    input  logic [`PS_WIDTH-1:0] raw,
    output ps_pkg::status_t      st,
    output logic                 at_limit,
    output logic [`PS_DOUBLE(4)-1:0] twice
);
  import ps_pkg::*;
  status_t s;
  always_comb begin
    s.st = (raw[7:6] == 2'd0) ? IDLE : (raw[7:6] == 2'd1) ? RUN : DONE;
    s.cnt = bump(raw[5:0]);
  end
  assign st = s;
  assign at_limit = s.cnt == 6'(LIMIT);
  assign twice = {raw[3:0], raw[7:4]};
endmodule
