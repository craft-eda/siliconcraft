module ihp_pads (clk, d, q);
  input clk;
  input d;
  output q;
  sg13g2_IOPadIn pad_clk (.pad(clk));
  sg13g2_IOPadIn pad_d (.pad(d));
  sg13g2_IOPadOut4mA pad_q (.pad(q));
endmodule
