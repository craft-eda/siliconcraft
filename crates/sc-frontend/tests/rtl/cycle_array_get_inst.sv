typedef struct packed {
  logic a;
  logic b;
} pair_t;

module demux_read (
  input  logic         sel,
  input  pair_t [1:0]  mst_rsp_i,
  output pair_t        slv_rsp_o
);
  assign slv_rsp_o.a = mst_rsp_i[sel].a;
  assign slv_rsp_o.b = 1'b0;
endmodule

module responder (
  input  pair_t req_i,
  output pair_t rsp_o
);
  assign rsp_o.a = 1'b0;
  assign rsp_o.b = req_i.b;
endmodule

module cycle_array_get_inst (
  input  logic  sel,
  input  logic  in_b,
  output pair_t out_rsp
);
  pair_t [1:0] mst_rsp;
  pair_t       slv_rsp;
  pair_t       req_to_resp;

  assign req_to_resp.a = 1'b0;
  assign req_to_resp.b = slv_rsp.a;

  responder u_resp (
    .req_i (req_to_resp),
    .rsp_o (mst_rsp[0])
  );
  assign mst_rsp[1] = '{a: 1'b1, b: in_b};

  demux_read u_demux (
    .sel       (sel),
    .mst_rsp_i (mst_rsp),
    .slv_rsp_o (slv_rsp)
  );
  assign out_rsp = slv_rsp;
endmodule
