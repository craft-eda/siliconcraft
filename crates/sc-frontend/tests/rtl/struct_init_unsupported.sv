// The parts of 7.2.2 that the exchange does not carry. An initial value that is not constant
// is slang's error and the struct type is not sent (the record `struct field initial value`).
// A static variable of a subroutine whose type has an initial value is the record `static`,
// because the value is set once and not at each call.
module struct_init_unsupported (
    input  logic [3:0] in,
    output logic [3:0] y,
    output logic [3:0] z,
    output logic [3:0] w
);
  typedef struct {
    logic [3:0] f = in;
  } bad_t;
  bad_t s;
  assign s.f = in;
  assign y = s.f;

  typedef struct {
    logic [3:0] g = 4'd7;
  } good_t;

  function automatic logic [3:0] get(input logic [3:0] a);
    static good_t t;
    t.g = a;
    return t.g;
  endfunction
  assign z = get(in);

  // A result or an output argument starts with the member values; not carried. An input
  // argument is written by the caller and is fine.
  function automatic good_t mk(input logic c, input good_t v);
    if (c) mk.g = v.g;
  endfunction
  assign w = mk(in[0], '{g: in}).g;
endmodule
