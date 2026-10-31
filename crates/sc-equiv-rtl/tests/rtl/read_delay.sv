// A delay control: the timing control is of a kind the mapping refuses, its parent is not.
module read_delay (
  output logic a
);
  initial begin
    #5 a = 1'b1;
  end
endmodule
