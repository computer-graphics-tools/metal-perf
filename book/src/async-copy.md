# Staging tiles in threadgroup memory

Copy a tile of device data into threadgroup memory when reuse or a new layout saves more than the copy costs.

## Overview

*Staging* copies device data into threadgroup memory so that threads can reuse or rearrange it. An asynchronous copy interface separates starting a copy from waiting for it. That alone doesn't mean a separate copy engine does the work, or that the copy overlaps with arithmetic.

Try direct device loads first. If you stage, make the layout known at compile time, initialize any values the copy may skip, and measure the complete operation.

The following figure shows the intended order with two staging buffers. Measure whether the load and the multiply really overlap.

![With two staging buffers in threadgroup memory, one buffer can receive the next tile from device memory while the kernel multiplies the tile in the other buffer.](images/async-copy.svg)

## Compare staging costs

One staging set for A `[BM,BK]` and B `[BK,BN]` uses:

`sizeof(A_element) × BM × BK + sizeof(B_element) × BK × BN`

For FP32 operands, this is `4 × BK × (BM + BN)` bytes before padding and other shared state. Two complete sets double the allocation. Static plus dynamic storage must fit the [resource limits](gpu-execution.md#check-pipeline-and-dispatch-limits).

The following table compares the common designs:

| Design | What you can gain | Main cost |
| --- | --- | --- |
| Direct device loads | No explicit staging allocation | Repeated loads without enough cache reuse |
| Cooperative single buffer | Reuse and layout conversion | Transfers and synchronization |
| Cooperative double buffer | A chance to prepare another tile during computation | Extra storage, address work, and synchronization |

Whether copies overlap with compute, use a dedicated engine, or change physical traffic needs separate measurements. Use [profiling](profiling.md) to find where time goes, and [performance comparison](autotuning.md) to time the complete operation.

## Check whether a copy pays off

`metal-perf roofline` measures this for your chip. Each threadgroup sums a 16 KiB block that is already in the cache, once from the device buffer and once through a copy in threadgroup memory. The `staging` lines report the time with the copy divided by the time without it. Below 1, the copy is faster.

The following table shows FP32 data on an M2 Max. Runs vary, so it gives the range over the quiet ones.

| Reads of each value | Time with the copy, relative to direct reads |
| ---: | --- |
| 1 | 1.2–1.8 |
| 4 | 0.55–0.67 |
| 16 | 0.38–0.55 |

A value that you read once isn't worth copying. From four reads on, the copy saved a third or more of the time on this chip. On an RTX 4090 the same test gained at most about 15%, so measure each chip that you target.

## Typed copy interface

This section describes the nonpublic AIR interface in compiler `32023.921.6`, build `26A434`.

> **Important:** This is an implementation reference, not an MSL API guarantee. The interface can change with any version.

`air.simdgroup_async_copy_2d.read.p3i8.p1i8` returns an opaque `%struct.copy_event*`. It takes the following arguments:

| Argument | AIR type | Meaning |
| ---: | --- | --- |
| 1 | `i64` | Element size in bytes |
| 2 | `i64` | Element alignment in bytes |
| 3 | `i8 addrspace(3)*` | Threadgroup destination |
| 4 | `i64` | Destination row stride in elements |
| 5 | `i64` | Destination element stride |
| 6 | `<2 x i64>` | Copy extent: columns, rows |
| 7 | `i8 addrspace(1)*` | Device source |
| 8 | `i64` | Source row stride in elements |
| 9 | `i64` | Source element stride |
| 10 | `<2 x i64>` | Source extent: columns, rows |
| 11 | `<2 x i64>` | Signed source origin: column, row |
| 12 | `i32` | Edge-handling mode |

To wait for the copy, call `air.wait_simdgroup_events(i32, %struct.copy_event**)`.

Address spaces, integer widths, signed origin conversion, and the event representation are all part of the ABI. MSL `long2` and `ulong2` have the same AIR vector width, but they can convert into it differently.

In the reference Metal 3.2 and 4.0 modes, the frontend rejects direct `air.*` assembly labels. Declaring a function with a matching name isn't enough to implement the operation.

## Implementation selection

The layout and mode decide which runtime helper the reference build uses:

| Layout and mode | Runtime helper |
| --- | --- |
| Compile-time contiguous layout | `air.simdgroup_async_copy_1d.read` |
| Two-dimensional mode 0, unit element strides | `air.simdgroup_async_copy_2d.read.noholes` |
| Two-dimensional mode 1, unit element strides | `air.simdgroup_async_copy_2d.read.edgeclamped.noholes` |
| Non-unit element strides | `air.simdgroup_async_copy_2d.read.withholes.v1` |

The `noholes` suffix means unit element strides in these implementations. Rows can still have padding, and the rectangle you request can cross source edges.

The mode-0 FP32 implementation uses participation loops, masked global vector loads, and threadgroup stores. Its lowering includes `llvm.agx3.load.with.emask.global.v4i32` and `llvm.agx3.store.with.emask.local.v4i32`. This is a sequence of instructions that threads run together. The source name doesn't identify a physical engine.

### Compile-time layout

When the compiler knows pitches, extents, and origins during specialization, it can select and inline a simpler implementation. A value you load from MSL `constant` memory stays a runtime value unless compilation makes it constant. See [compile-time constants](compiler.md#constant-memory-and-compile-time-constants).

### Non-unit element strides

For logical coordinate `(column=x,row=y)`:

`element_index = y × row_stride + x × element_stride`

For example, a logical `[rows=8,columns=64]` view with strides `(64,1)` is row-major. Strides `(1,8)` give a different permutation of the same 512 physical element indices. The source and destination mappings are independent.

Two views with the same physical input and output mapping may not compile to the same code. When you don't need a permutation, use contiguous views, which allow a simpler transfer.

## Edge-handling modes

The following behavior applies only to the reference FP32 implementations and supported layouts:

| Mode | In-bounds region | Right and bottom edges | Rectangles fully outside the source |
| --- | --- | --- | --- |
| 0 | Copies source values | Fills out-of-source destinations with zeros | Fills the requested region with zeros in the reference forms |
| 1 | Copies source values | Edge stripes can repeat the nearest valid source row or column | Don't assume complete coordinate-wise clamping |

Edge handling covers the region you request. Destination padding outside that region is separate.

### Signed origins

The mode-1 edge-stripe path uses signed division and remainder. It clamps each source coordinate it visits before loading, but it doesn't necessarily visit every requested destination coordinate.

Its interior column width is:

`min(copy_width, source_width - origin_x) - max(-origin_x, 0)`

This expression has no nonnegative clamp. Negative widths can make the top or bottom stripe counts negative, and reduce the signed loop bound `L + R + T + B`.

The following table shows a `[rows=3,columns=5]` source and a `[rows=3,columns=4]` copy:

| Origin: column, row | Left L | Right R | Top T | Bottom B | Stripe iterations |
| --- | ---: | ---: | ---: | ---: | ---: |
| `(-8,-4)` | 12 | 0 | -12 | 0 | 0 |
| `(-5,-4)` | 12 | 0 | -3 | 0 | 9 |
| `(8,4)` | 0 | 12 | 0 | -9 | 3 |

Destinations that the copy doesn't visit keep their previous values. Initialize staging storage when the bounds path you select doesn't guarantee every value you need. This table doesn't cover other modes, dtypes, or layouts.

## Participation and synchronization

A copy, its initialization, and its consumers can each divide work differently. Check each one separately.

### Wider threadgroups

If each element has one owner in your initialization or readback loop, that doesn't mean each has one owner inside the copy helper.

### SIMD-group-specific copy arguments

Separate SIMD groups can select disjoint source planes and destination regions. Within the scope of one cooperative transfer, keep the arguments that define it consistent. This private behavior doesn't change the participation requirements of public matrix operations.

### Partially filled SIMD groups

Nominal SIMD width, valid invocations, and active lanes are different quantities. Don't use a physical lane index in place of active-lane rank when a copy distributes work. Behavior for partial launches and divergence depends on the implementation.

### Conditional copy participation

Private implementations can keep valid-count reads and masked memory operations inside a conditional region. That isn't a public guarantee for arbitrary divergence, reconvergence, or per-lane arguments.

A threadgroup barrier after a copy synchronizes consumers only when all required producers have written their values. Threads that have ended no longer block a barrier, but they also don't supply missing tile data.

### Vector remainders

The reference FP32 helper processes four elements per bulk vector. For positive dimensions:

`q = copy_width / 4; r = copy_width % 4`

The remainder path requires `r > 0 && copy_height > 0` and begins at column `4*q`. S is the source-bounds mask, including row validity, and `R = (1 << r) - 1`. The two modes use these masks:

| Mode | Remainder load mask | Remainder store mask |
| --- | --- | --- |
| 0 | S | R |
| 1 | S | `S & R` |

The load mask protects source bounds. The store mask limits the width you requested. A narrow rectangle doesn't mean an equally narrow load mask, or a specific number of physical transactions.

The bulk loop uses the previous-valid rank and total-valid count. The remainder row loop advances by one. Logical addresses alone don't tell you which thread does the work, whether values are broadcast, whether transactions repeat, or whether the copy is free of races.

### Two copy events

The selected 1D and 2D lowerings generate event tag 3. Null-event lowering generates tag 0. Wait lowering can compare event categories 1 and 2 to select `llvm.agx2.syncbuf`. With tag 3, the compiler can remove event arrays and waits while explicit threadgroup barriers stay.

Keep the completion and visibility requirements of your source. When the compiler removes event bookkeeping, that doesn't mean a surrounding barrier is unnecessary. Uniform tags don't define other event categories, mixed waits, or arbitrary event-array lengths.

## See also

- [Threads, SIMD groups, and memory](gpu-execution.md): barriers and participation
- [Compiling and specializing kernels](compiler.md): make layout values known at compile time
- [Multiplying matrices efficiently](matmul.md): when direct device access is enough
- [Comparing kernel performance](autotuning.md): time the complete operation
