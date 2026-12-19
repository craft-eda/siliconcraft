// Proof wrapper of ibex_fetch_fifo: the property `ok_o` is the contiguity of the valid bits
// (entry i + 1 is valid only if entry i is). The inputs are free; there is no protocol
// assumption.
module fifo_inv_top (
  input  logic        clk_i,
  input  logic        rst_ni,
  input  logic        clear_i,
  input  logic        in_valid_i,
  input  logic [31:0] in_addr_i,
  input  logic [31:0] in_rdata_i,
  input  logic        in_err_i,
  input  logic        out_ready_i,
  input  logic        cheriot_force_uc_i,
  output logic [1:0]  ok_o
);
  logic [2:0] valid_q;
  logic [1:0] busy;
  logic       out_valid, out_err, out_err_plus2;
  logic [31:0] out_addr, out_rdata;

  ibex_fetch_fifo #(.NUM_REQS(2), .ResetAll(1'b0)) fifo_i (
    .clk_i, .rst_ni, .clear_i, .busy_o(busy),
    .in_valid_i, .in_addr_i, .in_rdata_i, .in_err_i, .cheriot_force_uc_i,
    .out_valid_o(out_valid), .out_ready_i, .out_addr_o(out_addr), .out_rdata_o(out_rdata),
    .out_err_o(out_err), .out_err_plus2_o(out_err_plus2), .probe_valid_o(valid_q)
  );

  assign ok_o[0] = ~valid_q[1] | valid_q[0];
  assign ok_o[1] = ~valid_q[2] | valid_q[1];
endmodule
