---
title: Pad adapters
---

## Decision

A chip whose RTL has a pad wrapper gets real pad cells by an adapter: a module with the name, parameters and ports of the wrapper, built on the pad cells of the kit. The corpus data names the adapter per variant and kit (`[[replace]]` of `bench/corpus/rtl-bench-overlay.toml`, page [Corpus method](/benchmarks/corpus-method/)). The upstream source stays unmodified, and its SHA-256 is checked at every run. Other kits keep the wrapper as a macro.

The adapter is `bench/corpus/adapters/sky130/prim_pad_wrapper.sv`, for the `prim_pad_wrapper` of OpenTitan Earl Grey on the `sky130_ef_io` cells. Earl Grey has 70 pads (23 dedicated and 47 muxed).

| Pad type | Pads | Cell |
|---|---|---|
| `BidirStd` | 43 | `sky130_ef_io__gpiov2_pad_wrapped` |
| `BidirOd` | 16 | `sky130_ef_io__gpiov2_pad_wrapped` |
| `BidirTol` | 2 | `sky130_ef_io__gpiov2_pad_wrapped` |
| `DualBidirTol` | 2 | `sky130_ef_io__gpiov2_pad_wrapped` |
| `InputStd` | 5 | `sky130_ef_io__gpiov2_pad_wrapped`, output never enabled |
| `AnalogIn0`, `AnalogIn1` | 1 and 1 | `sky130_ef_io__analog_pad` |

The library has one digital pad, so the voltage tolerant pad types use it too; the open drain types use its open drain drive mode. The analog pad has no data pin: the analog consumer is wired to the pad net by the chip, as upstream, and the digital outputs of the adapter are 0. Any other pad type is an elaboration error. The supplies are no ports of the adapter; the I/O ring connects them by abutment.

## Control of the digital pad

The pad has three drive mode bits and separate input disable and output enable pins [@sky130-fd-io-guide, Table 102]. The adapter drives them from the attributes of the wrapper, in logic:

| State | `OE_N` | `OUT` | `DM` |
|---|---|---|---|
| driving, `od_en` | 0 | output data | 100, open drain |
| driving, `drive_strength[0]` 1 | 0 | output data | 110, push-pull |
| driving, `drive_strength[0]` 0 | 0 | output data | 111, the two 5 kOhm drivers |
| not driving, `pull_en` | 0 | `pull_select` | 111 |
| not driving, no pull | 1 | `pull_select` | 001, input only |

The driver is on when `oe_i` is set after the virtual open drain, as in the generic model. The output and the input are inverted by `invert`. `INP_DIS` is the complement of `ie_i` and not `input_disable`. A pull is a resistive drive because the pad has no pull while its output is tri-stated.

## Inputs that are tied

The wrapper has no signal for these inputs, so they take the value of a pad in normal operation with no analog function and no power sequencing. Each tie stays inside the supply domain that the Liberty file gives the input (`input_voltage` and related power pin of the pin):

| Input | Value | Domain in the Liberty file | Source of the value |
|---|---|---|---|
| `ENABLE_H`, `ENABLE_INP_H`, `HLD_H_N` | 1 | I/O (`VDDIO`) | `TIE_HI_ESD` of the pad, as the guide does for `ENABLE_INP_H` [@sky130-fd-io-guide, Table 107] |
| `ENABLE_VDDA_H` | 1 | I/O (`VDDA`, a 3.3 V level) | `TIE_HI_ESD` of the pad |
| `ENABLE_VSWITCH_H` | 0 | I/O (`VSWITCH`) | `TIE_LO_ESD` of the pad: the pumped supply is unused |
| `ENABLE_VDDIO` | 1 | core (`VCCHIB`) | the constant 1 of the core domain; a tie pin of the I/O domain would cross domains |
| `HLD_OVR`, `ANALOG_EN`, `ANALOG_SEL`, `ANALOG_POL` | 0 | core (`VCCD`) | constants of the core domain: the analog multiplexer is off [@sky130-fd-io-guide, Table 106] |
| `IB_MODE_SEL`, `VTRIP_SEL` | 0 | core (`VCCD`) | constants: the CMOS thresholds of the I/O supply [@sky130-fd-io-guide, Table 109] |
| `SLOW` | 0 | core (`VCCD`) | constant: the default edge rate |

The pad is on and not held.

The pad cannot honour `slew_rate`, `schmitt_en`, `keep_en` and `drive_strength[3:1]`, so the adapter does not read them; a comment in the adapter lists them. `od_en` of a driving pad selects the open drain mode of the cell. `virt_od_en` is honoured in logic, as in the generic model. The scan inputs and the power sequencing inputs are unused, as in the generic model.

## Binding the cells

The adapter instantiates the pad cells through modules it declares without a body, one per cell (`cells` of the row). The flow binds each to the library cell of the same name as a black box. The frontend binds a bus pin (`DM`) and a bidirectional pin (`PAD`) of a library cell through the ports of such a module, and not by a direct instance of the cell. The library of the cells is built from the files that the row names in the I/O package of the kit (`SC_SKY130_IO`) and is loaded with the macro views, and the timer reads its Liberty file, so the timing arcs of the pad replace the arcs of the stub of the wrapper.

## Result

Earl Grey on sky130 with full buffering goes through every step of the synthesis flow with the adapter: 1165205 cells, 147139 flops, 10.01 mm2 (the netlist keeps 68 GPIO pad instances and 2 analog pad instances). The timer reports the 68 bidirectional pad pins (`TIM0114`) and reads the Liberty arcs of the pad cell in place of the arcs of the stub. In the constraint check `TIM0103` is absent and `TIM0505` is at 263 endpoints. The run took 2512 s wall and 3931 s CPU (the buffer step 2348 s CPU), peak 11.9 GiB (the buffer step), on a shared host.

The trial placement of the stage `buffer` has no pad ring and places the pads as movable objects (page [Slack and wire models](/design/frontend-and-synthesis/timing-driven/slack-and-wire-models/)), so their pins have a location for the wire model.

## Evidence

Unit tests of the table (every error, every unknown or missing key, the kit that is not the row's), of the file list (the adapter in the place of the source, the hash check), of the library of the pad cells, and of the adapter (the ports and parameters equal those of the upstream module, which needs the package).

## What would change it

A kit with a pad that has a pull or a tolerant mode of its own would use it for the pad types that share the one digital pad here. An equivalence check of an adapter against the generic wrapper would need a model of the pad in the checker. A cell that the frontend can instantiate with bus and bidirectional pins directly would make the declarations of the cells unnecessary.
