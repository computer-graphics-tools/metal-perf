# Multiplying matrices efficiently

Choose an operand layout, execution scope, tile size, and accumulation precision that keep the matrix hardware supplied with data.

## Overview

A matrix kernel computes its output in tiles. The tile size decides how often you reuse each operand, how much work runs in parallel, how you handle edges, and how many intermediate values stay live.

Start from the shapes and tile sizes that Apple recommends for M5, keep full tiles on static extents, and handle partial tiles on a separate path. Then measure the complete operation, not only the product.

## Describe the operation and its layout

A matrix multiplication computes:

```text
D[M,N] = A[M,K] × B[K,N]
```

The mathematical shape doesn't depend on storage order. In a row-major view, you find element `(row,column)` at:

`base + row × row_stride + column × element_stride`

Strides count elements unless an interface says bytes. A transposed view changes how coordinates map to addresses. It doesn't necessarily move data.

A kernel computes the product tile by tile. It walks along K and adds each partial product to the same output tile:

![One tile of the output D is the product of a row of tiles of A and a column of tiles of B. The kernel walks along K, and adds each partial product to the same output tile.](images/matmul-tiles.svg)

The following table defines the quantities to keep apart when you reason about cost:

| Quantity | Definition |
| --- | --- |
| Useful matrix work | `2 × M × N × K` multiply/add operations on logical elements |
| Arithmetic intensity | Useful operations divided by bytes at the named memory interface |
| Logical bytes | Operand, result, and metadata representation |
| Physical traffic | Bytes transferred at a measured cache or memory interface |
| Complete operation | Operand preparation, product, reduction or epilogue, and required dependencies |

Quantized operands can take fewer logical bytes, but they add unpacking, conversion, scale, and zero-point work. Don't read logical bytes as DRAM traffic.

## Choose an execution scope

![The output matrix divides into threadgroup tiles. Each threadgroup has 2 by 2 SIMD groups, and each SIMD group computes a 32 by 32 tile: it accumulates over K, applies the epilogue, and stores the result.](images/matmul-hierarchy.svg)

The execution scope sets which threads work on one operation together. The following table compares the scopes:

| Scope | How work is distributed | Who takes part |
| --- | --- | --- |
| `execution_simdgroup` | One SIMD group owns the operation | Every thread in that SIMD group calls `run` uniformly |
| `execution_simdgroups<N>` | The configured SIMD groups share the operation | Every thread in the configured scope calls `run` uniformly |
| Threadgroup grid | Independent output tiles | No fixed order or simultaneous residency is guaranteed |

In MSL 4.1, a TensorOps scope is either one SIMD group or all SIMD groups in the threadgroup.

You can use a condition that selects whole SIMD groups to skip independent single-group operations. A condition that excludes only some threads in an operation's scope breaks the participation requirement. For the full rules, see [execution requirements](gpu-execution.md#check-pipeline-and-dispatch-limits).

## Pick a tensor type for each operand

An MSL tensor combines a storage pointer with a rank, extents, and strides. Device and threadgroup tensors are views of memory. A *cooperative tensor* spreads its elements across the participating threads, in the way the operation requires.

The following table shows when to use each one:

| Type | Use it to | Watch for |
| --- | --- | --- |
| Device tensor | Read operands or write results directly in device memory | Bounds, alignment, strides, and resource lifetime |
| Threadgroup tensor | Share or rearrange operands between operations | Shared allocation and synchronization |
| Cooperative tensor | Keep distributed intermediate values between compatible operations | Element ownership and execution scope, which the operation defines |

Move data with cooperative load and store operations when the transfer is compatible. Accessing cooperative elements one at a time can prevent vectorization.

A cooperative intermediate lets you fuse operations without a round trip through threadgroup or device memory. If you need your own mapping of elements to threads, you may need an explicit shared-memory copy.

## Choose tile sizes

Larger tiles reuse operands more, and cost more storage. The following table lists the trade-offs:

| Parameter | What you gain by increasing it | What limits it |
| --- | --- | --- |
| Threadgroup M/N tile | More reuse between SIMD groups | Fewer independent tiles, more edge waste, and storage pressure |
| SIMD group M/N tile | More arithmetic per operand load | More accumulators and longer live ranges |
| K step | Less repeated setup and synchronization | Larger working set and more work between barriers |
| Independent accumulators | More independent arithmetic | More register and private storage |
| Split-K partitions | More parallel work when the output has few tiles | Partial-result traffic, a reduction, and a changed accumulation order |

For M5 GEMM (general matrix multiplication) with 16-bit floating-point operands, the [MPP programming guide](https://developer.apple.com/download/files/Metal-Performance-Primitives-Programming-Guide.pdf) gives these starting points:

| Parameter | Starting point | When to change it |
| --- | --- | --- |
| SIMD group arrangement | 2 × 2 per threadgroup | Tune for problem size and operand dtype |
| Output tile per SIMD group | 32 × 32 | Larger tiles increase reuse and live storage |
| K interval between synchronization points | 128 | Balance synchronization overhead against the cache working set |
| Logical output-tile traversal | Morton order | Improves spatial locality; doesn't specify physical core affinity |
| Aligned full tiles | Static tensor extents | Keep bounds-aware dynamic extents on partial axes |

**Read operands directly from device memory first.** The guide's optimized GEMM paths don't need explicit threadgroup staging, because the cache hierarchy supplies the reuse. Add staging or software pipelining only when the gain exceeds its storage, transfer, and synchronization cost.

**Keep SIMD groups close together along K.** A periodic `threadgroup_barrier(mem_flags::mem_none)` can limit how far the cache working set grows. It coordinates execution without requesting a memory fence, so it doesn't replace the visibility operations that a shared-memory producer and consumer need.

## Specialize full tiles and check partial ones

With static extents, the compiler can remove bounds checks from aligned full tiles. Use function constants to select between the aligned path and the partial-tile path, and use dynamic extents only on an axis that needs checks.

> **Important:** An empty output tile can still own input preparation or shared-memory writes that other threads need. Return early only when the cooperative execution scope and all data dependencies stay satisfied.

## Preserve accumulation precision

The mode you write in source and the accumulator the hardware uses are separate properties:

- **Device destination:** multiply-accumulate can compile to a zero-accumulator matrix operation followed by additions.
- **Compatible cooperative destination:** the operation can use tied matrix accumulator registers.

The [native matrix forms](instruction-set.md#matrix-operations) list the encodings for the reference build.

Keep input signedness, conversion rules, accumulator precision, and reduction order the same when you change a kernel. Reassociation can change cancellation and final rounding. Relaxed FP32 matrix arithmetic has its own [precision scope](instruction-set.md#strict-and-relaxed-fp32).

Packed low-bit storage doesn't mean native low-bit multiplication. The reference INT8×INT4 implementation widens packed nibbles before integer matrix operations. Mixed half×INT8 converts the integer operand before floating-point matrix arithmetic.

## Fuse the epilogue

An *epilogue* applies operations to the matrix result before its final store. You can fuse bias, scaling, conversion, and elementwise activation while the result stays in compatible cooperative storage.

A quantized value is `w = scale × (code - zero_point)`. Its packing, group boundaries, and signedness are part of the operand's definition. Converting and applying the scale stays part of the complete operation, even when the matrix product uses native integer instructions.

Fusion reduces intermediate transfers and dispatch overhead. It can also increase live storage and constrain the numerical order. Compare complete operations with the same output requirements, as [Comparing performance](autotuning.md) describes.

## See also

- [Threads, SIMD groups, and memory](gpu-execution.md): participation and synchronization rules
- [Compiling and specializing kernels](compiler.md): how the compiler specializes tiles
- [Staging tiles in threadgroup memory](async-copy.md): when a staging copy pays off
- [G17 instruction reference](instruction-set.md): matrix instruction forms
