// Registers and combinational blocks that read and write members of the elements of an interface
// array port, with handshakes in both directions, and an interface with a clock port.
interface iface_arr_seq_bus #(
    parameter int W = 4
) (
    input logic clk
);
  logic [W-1:0] d;
  logic v;
  logic r;
  modport src(output d, output v, input r, input clk);
  modport snk(input d, input v, output r, input clk);
endinterface

module iface_arr_seq_mux (
    iface_arr_seq_bus.snk in[0:2],
    iface_arr_seq_bus.src out,
    input logic [1:0] sel
);
  logic [2:0][3:0] d;
  logic [2:0] v;
  for (genvar i = 0; i < 3; i++) begin : g
    assign d[i] = in[i].d;
    assign v[i] = in[i].v;
    always_comb begin
      in[i].r = 1'b0;
      if (sel == 2'(i)) in[i].r = out.r;
    end
  end
  always_comb begin
    out.d = d[0];
    out.v = v[0];
    for (int i = 1; i < 3; i++)
      if (sel == 2'(i)) begin
        out.d = d[i];
        out.v = v[i];
      end
  end
endmodule

module iface_arr_seq_reg (
    iface_arr_seq_bus.src o[1:0],
    input logic [7:0] a,
    input logic en
);
  always_ff @(posedge o[0].clk)
    if (en) begin
      o[0].d <= a[3:0];
      o[1].d <= a[7:4];
    end
  assign o[0].v = en;
  assign o[1].v = ~en;
endmodule

module iface_arr_seq (
    input logic clk,
    input logic [7:0] a,
    input logic en,
    input logic [1:0] sel,
    input logic r,
    output logic [3:0] y_d,
    output logic y_v,
    output logic [2:0] y_r,
    output logic [3:0] y_name
);
  iface_arr_seq_bus b[0:2] (.clk(clk));
  iface_arr_seq_bus o (.clk(clk));
  iface_arr_seq_reg rg (.o(b[0:1]), .a(a), .en(en));
  assign b[2].d = a[5:2];
  assign b[2].v = a[0];
  iface_arr_seq_mux mx (.in(b), .out(o), .sel(sel));
  assign o.r = r;
  assign y_d = o.d;
  assign y_v = o.v;
  assign y_r = {b[2].r, b[1].r, b[0].r};
  assign y_name = b[1].d;
endmodule
