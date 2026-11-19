// Runs one mockturtle pass on a combinational AIGER file for `cargo xtask oracle logic`.
//
//   mockturtle-driver <pass> <in.aig> <out.aig>
//
// Passes: `balance` (AIG balancing, the default parameters) and `sop-balance` (SOP balancing
// with 6-input cuts, the parameters of the mockturtle documentation). The result is written as
// binary AIGER and one line of JSON is printed: {"pass", "ands", "levels"}. No time is printed,
// so a run with the same input gives the same line. An unknown pass, an unreadable input or a
// sequential input or an output file that cannot be written is an error (exit 1, a message on
// stderr).
#include <cstdio>
#include <fstream>
#include <string>

#include <lorina/aiger.hpp>
#include <mockturtle/algorithms/aig_balancing.hpp>
#include <mockturtle/algorithms/balancing.hpp>
#include <mockturtle/algorithms/balancing/sop_balancing.hpp>
#include <mockturtle/algorithms/cleanup.hpp>
#include <mockturtle/io/aiger_reader.hpp>
#include <mockturtle/io/write_aiger.hpp>
#include <mockturtle/networks/aig.hpp>
#include <mockturtle/views/depth_view.hpp>

using namespace mockturtle;

int main( int argc, char** argv )
{
  if ( argc != 4 )
  {
    std::fprintf( stderr, "usage: mockturtle-driver <pass> <in.aig> <out.aig>\n" );
    return 1;
  }
  const std::string pass = argv[1];
  aig_network aig;
  if ( lorina::read_aiger( argv[2], aiger_reader( aig ) ) != lorina::return_code::success )
  {
    std::fprintf( stderr, "cannot read %s\n", argv[2] );
    return 1;
  }
  if ( aig.num_cis() != aig.num_pis() )
  {
    std::fprintf( stderr, "%s has latches; the oracle runs combinational AIGs only\n", argv[2] );
    return 1;
  }
  aig_network out;
  if ( pass == "balance" )
  {
    aig_balance( aig );
    out = cleanup_dangling( aig );
  }
  else if ( pass == "sop-balance" )
  {
    sop_rebalancing<aig_network> fn;
    balancing_params ps;
    ps.cut_enumeration_ps.cut_size = 6u;
    out = cleanup_dangling( balancing( aig, { fn }, ps ) );
  }
  else
  {
    std::fprintf( stderr, "unknown pass `%s` (balance, sop-balance)\n", pass.c_str() );
    return 1;
  }
  std::ofstream os( argv[3], std::ofstream::out | std::ofstream::binary );
  if ( os )
  {
    write_aiger( out, os );
    os.flush();
  }
  if ( !os )
  {
    std::fprintf( stderr, "cannot write %s\n", argv[3] );
    return 1;
  }
  depth_view d{ out };
  std::printf( "{\"pass\":\"%s\",\"ands\":%u,\"levels\":%u}\n", pass.c_str(),
               static_cast<unsigned>( out.num_gates() ), static_cast<unsigned>( d.depth() ) );
  return 0;
}
