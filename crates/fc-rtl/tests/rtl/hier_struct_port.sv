// Unpacked struct ports, with a nested unpacked struct and an unpacked array of unpacked structs
// as members: one port for each leaf, `s.a`, `s.n.b`, `s.arr[1].c` (as synthesis names them).
package hier_struct_port_pkg;
  typedef struct packed {
    logic [2:0] hi;
    logic [1:0] lo;
  } pk_t;
  typedef struct {
    logic c;
    pk_t  d;
  } el_t;
  typedef struct {
    logic [3:0] b;
  } in_t;
  typedef struct {
    logic [1:0] a;
    in_t        n;
    el_t        arr[2];
  } s_t;
endpackage

module hier_struct_port_leaf (
    input  hier_struct_port_pkg::s_t si,
    output hier_struct_port_pkg::s_t so,
    output logic [3:0] y
);
  assign so.a = ~si.a;
  assign so.n.b = si.n.b + 4'd1;
  for (genvar k = 0; k < 2; k++) begin : g
    assign so.arr[k].c = si.arr[1-k].c;
    assign so.arr[k].d = si.arr[k].d;
  end
  assign y = si.n.b ^ {3'b0, si.arr[0].c};
endmodule

module hier_struct_port (
    input  logic [1:0] a,
    input  logic [3:0] b,
    input  logic [1:0] c,
    input  logic [4:0] d0,
    input  logic [4:0] d1,
    output logic [1:0] oa,
    output logic [3:0] ob,
    output logic [1:0] oc,
    output logic [4:0] od0,
    output logic [4:0] od1,
    output logic [3:0] y
);
  hier_struct_port_pkg::s_t si, so;
  assign si.a = a;
  assign si.n.b = b;
  assign si.arr[0].c = c[0];
  assign si.arr[1].c = c[1];
  assign si.arr[0].d = d0;
  assign si.arr[1].d = d1;
  hier_struct_port_leaf u (.si(si), .so(so), .y(y));
  assign oa = so.a;
  assign ob = so.n.b;
  assign oc = {so.arr[1].c, so.arr[0].c};
  assign od0 = so.arr[0].d;
  assign od1 = so.arr[1].d;
endmodule
