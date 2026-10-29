// A computed part select whose start has 63 bits and that the slice size cuts into runs is an
// error of its own: the start and the offsets of the runs do not fit the sum that the worker
// writes. The same select that is not cut is lowered.
module stream_select_wide (
    input  logic [3:0]  a,
    input  logic [62:0] s,
    output logic [15:0] w,
    output logic [15:0] w_whole
);
  always_comb begin
    w       = '0;
    w_whole = '0;
    {<<{w[s+:4]}} = a;
    {>>{w_whole[s+:4]}} = a;
  end
endmodule
