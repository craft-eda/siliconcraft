// A `unique case` over a field of a variable that the paths leave alone, in a block whose
// guard reads that field through a continuous assignment (the issue logic of a vector
// coprocessor controller). No bit of the field loops: every path keeps the field as it is, so
// the merge of the paths is that field and does not read the select (IEEE 1800-2023 12.5, 6.4).
module case_hold_field_unique (
    input  logic [1:0] ex_in,
    input  logic [3:0] a,
    input  logic [3:0] b,
    input  logic [3:0] c,
    input  logic       rdy,
    output logic [1:0] ex_o,
    output logic [3:0] d_o,
    output logic       v_o
);
  typedef struct packed {
    logic [1:0] ex;
    logic [3:0] d;
  } req_t;

  req_t r;
  logic valid, stall;

  assign stall = ~rdy & (r.ex == 2'd0);

  always_comb begin
    r     = '{ex: ex_in, d: 4'd0};
    valid = !stall;
    if (valid) begin
      unique case (r.ex)
        2'd0: r.d = a;
        2'd1: r.d = b;
        2'd2: r.d = c;
        default: ;
      endcase
    end
  end

  assign ex_o = r.ex;
  assign d_o  = r.d;
  assign v_o  = valid;
endmodule
