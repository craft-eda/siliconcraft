// A computed part select of an ascending vector that the slice size cuts into runs is an error
// of its own; the same select that is not cut is lowered.
module stream_select_asc (
    input  logic [3:0]  a,
    input  logic [2:0]  s,
    output logic [0:15] w,
    output logic [0:15] w_whole
);
  always_comb begin
    w       = '0;
    w_whole = '0;
    {<<{w[s+:4]}} = a;
    {>>{w_whole[s+:4]}} = a;
  end
endmodule
