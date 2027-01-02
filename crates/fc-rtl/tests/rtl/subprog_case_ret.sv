// A `return` in the items of a `case` whose selector may be x, with statements after the case
// (IEEE 1800-2023 12.5, 13.4.1). The statements after the case run only on the paths that no
// item returned on: each arm that goes on is followed by them.
module subprog_case_ret (
  input  logic [1:0] size_i, addr_i, v_i,
  input  logic [2:0] z_i,
  input  logic [3:0] a_i,
  // A bit of a mask that is set makes the bit of the input an x.
  input  logic [1:0] size_m, addr_m, v_m,
  input  logic [2:0] z_m,
  output logic [3:0] y_be, y_cz, y_un, y_after, y_inner,
  output logic [3:0] y_dsel,
  output bit   [3:0] y_two
);
  logic [1:0] size, addr, v;
  logic [2:0] z;
  always_comb begin
    for (int i = 0; i < 2; i++) begin
      size[i] = size_m[i] ? 1'bx : size_i[i];
      addr[i] = addr_m[i] ? 1'bx : addr_i[i];
      v[i] = v_m[i] ? 1'bx : v_i[i];
    end
    for (int i = 0; i < 3; i++) z[i] = z_m[i] ? 1'bx : z_i[i];
  end

  // The shape of `be_gen_32` of ariane_pkg: nested cases whose items return, a `default` that
  // does nothing, one inner case that covers its selector, and a return at the end.
  function automatic logic [3:0] be_gen(logic [1:0] a, logic [1:0] sz);
    case (sz)
      2'b10: begin
        return 4'b1111;
      end
      2'b01: begin
        case (a[1:0])
          2'b00:   return 4'b0011;
          2'b01:   return 4'b0110;
          2'b10:   return 4'b1100;
          default: ;
        endcase
      end
      2'b00: begin
        case (a[1:0])
          2'b00: return 4'b0001;
          2'b01: return 4'b0010;
          2'b10: return 4'b0100;
          2'b11: return 4'b1000;
        endcase
      end
    endcase
    return 4'b0;
  endfunction
  assign y_be = be_gen(addr, size);

  // casez: wildcard items; no item matches 3'b00?.
  function automatic logic [3:0] fz(logic [2:0] s);
    casez (s)
      3'b1??: return 4'd1;
      3'b01?: return 4'd2;
    endcase
    return 4'd3;
  endfunction
  assign y_cz = fz(z);

  // unique case: an item that does not return, a default that does, a return after.
  function automatic logic [3:0] fu(logic [1:0] s);
    unique case (s)
      2'b00:   return 4'd1;
      2'b01:   ;
      default: return 4'd7;
    endcase
    return 4'd9;
  endfunction
  assign y_un = fu(v);

  // Items that assign and go on: the code after the case reads what the item left.
  function automatic logic [3:0] fa(logic [1:0] s);
    logic [3:0] r;
    r = 4'd5;
    case (s)
      2'b00:   return 4'd1;
      2'b01:   r = 4'd6;
      2'b10:   r = 4'd5;
      default: ;
    endcase
    return r + 4'd1;
  endfunction
  assign y_after = fa(v);

  // The inner case is the last statement of the first item, and a statement follows the outer case.
  function automatic logic [3:0] fi(logic [1:0] s, logic [1:0] t);
    case (s)
      2'b00: begin
        case (t)
          2'b00: return 4'd2;
          2'b01: return 4'd3;
        endcase
      end
      2'b01: return 4'd4;
      default: ;
    endcase
    return 4'd8;
  endfunction
  assign y_inner = fi(size, addr);

  // A two-state result: the merge is stored through the conversion, an x bit reads 0.
  function automatic bit [3:0] fb(logic [1:0] s);
    case (s)
      2'b00: return 4'd1;
      2'b01: return 4'd2;
    endcase
    return 4'd3;
  endfunction
  assign y_two = fb(v);

  // A selector that is defined: the statements after the case run once, on the paths no item
  // returned on.
  function automatic logic [3:0] fd(bit [1:0] s, logic [3:0] a);
    logic [3:0] r;
    r = a;
    case (s)
      2'b00:   return 4'd0;
      2'b01:   r = r + 4'd1;
      default: ;
    endcase
    return r;
  endfunction
  assign y_dsel = fd(v_i, a_i);
endmodule
