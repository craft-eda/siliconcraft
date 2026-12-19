// Monitor of ibex_fetch_fifo (unmodified Ibex), see prefetch_mon.sv. No assumption: the
// valid bits are a thermometer code (entry i + 1 is valid only if entry i is) for every input.
module fifo_mon (
  input  logic [2:0] \reg:valid_q[2:0] ,
  output logic       valid_is_thermometer
);
  assign valid_is_thermometer = (~\reg:valid_q[2:0] [1] | \reg:valid_q[2:0] [0])
                              & (~\reg:valid_q[2:0] [2] | \reg:valid_q[2:0] [1]);
endmodule
