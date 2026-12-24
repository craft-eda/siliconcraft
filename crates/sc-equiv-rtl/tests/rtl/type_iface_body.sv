// Types declared in the body of an interface (IEEE 1800-2023 25.3, 6.18): slang writes the body of
// instances with the same parameters once, and the type of a name through another one is a link
// to an alias that the file does not hold. Two parameter sets give the types of one name two
// widths, and one member has its type from a type parameter.
interface type_bus_if #(
  parameter int unsigned W = 2,
  parameter type user_t = logic
) ();
  typedef struct packed { logic last; logic [W-1:0] id; } tag_t;
  typedef struct packed { logic rw; logic [W:0] addr; tag_t [1:0] tag; } req_t;
  typedef struct packed { logic last; logic [W-1:0] id; } cell_t;
  typedef cell_t [1:0] tags_t;
  req_t  req;
  tags_t more;
  user_t user;
  logic  ready;
  modport master (output req, output more, output user, input ready);
  modport slave (input req, input more, input user, output ready);
endinterface

module type_iface_drv #(
  parameter int unsigned N = 1,
  parameter int unsigned B = 10
) (
  input logic [N-1:0][B-1:0] a,
  output logic [N-1:0] rdy,
  type_bus_if.master m [N]
);
  for (genvar i = 0; i < N; i++) begin : g
    assign m[i].req = a[i];
    assign m[i].user = a[i];
    assign m[i].more = ~a[i];
    assign rdy[i] = m[i].ready;
  end
endmodule

module type_iface_stage #(
  parameter int unsigned N = 1
) (
  type_bus_if.slave  s [N],
  type_bus_if.master m [N]
);
  for (genvar i = 0; i < N; i++) begin : g
    always_comb begin
      m[i].req = s[i].req;
      m[i].req.tag[1] = s[i].req.tag[0];
      m[i].req.tag[0].id = ~s[i].req.tag[1].id;
    end
    assign m[i].user = s[i].user;
    assign m[i].more[1] = s[i].more[0];
    assign m[i].more[0] = s[i].more[1];
    assign s[i].ready = m[i].ready ^ s[i].req.rw;
  end
endmodule

// A single port, so its names have no element of an array.
module type_iface_one #(
  parameter int unsigned B = 10
) (
  type_bus_if.slave s,
  output logic [B-1:0] y,
  output logic [7:0] y_sum,
  output logic [7:0] y_user,
  output logic [3:0] y_more
);
  assign y = s.req;
  assign y_sum = s.req.tag[1].id + s.req.addr;
  assign y_user = s.user;
  assign y_more = {s.more[1].last, 3'(s.more[0].id)};
  assign s.ready = s.req.tag[0].last;
endmodule

module type_iface_body (
  input  logic [1:0][9:0]  a,
  input  logic [0:0][12:0] b,
  output logic [1:0]       r_a,
  output logic             r_b,
  output logic [9:0]       y0,
  output logic [9:0]       y1,
  output logic [12:0]      y2,
  output logic [7:0]       s0,
  output logic [7:0]       s1,
  output logic [7:0]       s2,
  output logic [7:0]       u0,
  output logic [7:0]       u1,
  output logic [7:0]       u2,
  output logic [3:0]       m0,
  output logic [3:0]       m1,
  output logic [3:0]       m2
);
  type_bus_if in [2] ();
  type_bus_if out [2] ();
  type_bus_if #(.W(3), .user_t(logic [4:0])) win [1] ();
  type_bus_if #(.W(3), .user_t(logic [4:0])) wout [1] ();

  type_iface_drv #(.N(2)) d (.a, .rdy(r_a), .m(in));
  type_iface_stage #(.N(2)) u (.s(in), .m(out));
  type_iface_one o0 (.s(out[0]), .y(y0), .y_sum(s0), .y_user(u0), .y_more(m0));
  type_iface_one o1 (.s(out[1]), .y(y1), .y_sum(s1), .y_user(u1), .y_more(m1));

  type_iface_drv #(.N(1), .B(13)) wd (.a(b), .rdy(r_b), .m(win));
  type_iface_stage #(.N(1)) wu (.s(win), .m(wout));
  type_iface_one #(.B(13)) wo (.s(wout[0]), .y(y2), .y_sum(s2), .y_user(u2), .y_more(m2));
endmodule
