// An attribute instance (5.12) and a data type as an operand of $bits (20.6.2), as the PULP
// SRAM stubs and the CVA6 branch target buffer write them.
module read_attr_datatype (
    input  logic [3:0] a,
    output logic [3:0] y
);
  typedef struct packed {
    logic [1:0] hi;
    logic [1:0] lo;
  } pair_t;
  localparam int W = $bits(pair_t);
  (* keep = "true" *) logic [W-1:0] t;
  (* dont_touch = "true" *)
  assign t = a;
  assign y = t;
endmodule
