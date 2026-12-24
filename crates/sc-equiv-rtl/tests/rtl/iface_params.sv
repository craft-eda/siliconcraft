// Parameters of an interface read through a port and through a later instance, an interface used
// in two modules, and a struct member of an element (IEEE 1800-2023 25.5, 6.20).
package iface_params_pkg;
  typedef struct packed {
    logic [2:0] tag;
    logic [4:0] val;
  } pkt_t;
endpackage

interface iface_params_bus #(
    parameter int W = 4,
    parameter logic [3:0] K = 4'd3
);
  iface_params_pkg::pkt_t p;
  logic [W-1:0] d;
  modport src(output p, output d);
  modport snk(input p, input d);
endinterface

module iface_params_use (
    iface_params_bus.snk i[1:0],
    iface_params_bus.snk j,
    output logic [7:0] y,
    output logic [3:0] z
);
  logic [i[0].W-1:0] t;
  assign t = i[1].d;
  assign y = {i[0].p.tag, i[1].p.val} + 8'(t) + 8'(j.W);
  assign z = j.K ^ i[1].K ^ j.d[3:0];
endmodule

module iface_params_inner (
    input logic [7:0] a,
    output logic [7:0] y,
    output logic [3:0] z
);
  iface_params_bus #(.W(6), .K(4'd9)) l[0:1] ();
  iface_params_bus #(.W(5), .K(4'd12)) m ();
  assign l[0].p = a;
  assign l[1].p.tag = a[2:0];
  assign l[1].p.val = ~a[4:0];
  assign l[0].d = a[5:0];
  assign l[1].d = a[7:2];
  assign m.d = a[4:0];
  assign m.p = '0;
  iface_params_use u (.i(l), .j(m), .y(y), .z(z));
endmodule

module iface_params (
    input logic [7:0] a,
    output logic [7:0] y,
    output logic [3:0] z,
    output logic [7:0] y_name,
    output logic [3:0] y_k
);
  iface_params_inner n (.a(a), .y(y), .z(z));
  iface_params_bus #(.W(6), .K(4'd9)) x[0:1] ();
  for (genvar i = 0; i < 2; i++) begin : g
    assign x[i].p = a ^ {8{i[0]}};
    assign x[i].d = a[5:0];
  end
  assign y_name = {x[1].p.val, x[0].p.tag} & 8'(x[1].d);
  assign y_k = x[1].K;
endmodule
