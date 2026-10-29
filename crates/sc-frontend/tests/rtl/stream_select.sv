// A stream target whose operands are selects with a computed index: a part select with a start
// that the slice size cuts into runs, a part select that is not cut, and an element of an
// unpacked array. Each run of the part select is a part select with the start moved.
module stream_select (
    input  logic [9:0]  a,
    input  logic [2:0]  s,
    input  logic [1:0]  k,
    output logic [15:0] w,
    output logic [15:0] w_down,
    output logic [15:0] w_whole,
    output logic [15:0] w_four,
    output logic [7:0]  m[4]
);
  always_comb begin
    w       = '0;
    w_down  = '0;
    w_whole = '0;
    w_four  = '0;
    {<<{w[s+:4]}} = a[3:0];
    {<<{w_down[s-:4]}} = a[7:4];
    {>>{w_whole[s+:4]}} = a[3:0];
    {<<2{w_four[s+:4], w_four[12:9]}} = a[7:0];
    for (int j = 0; j < 4; j++) m[j] = '0;
    {<<{m[k]}} = a[7:0];
  end
endmodule
