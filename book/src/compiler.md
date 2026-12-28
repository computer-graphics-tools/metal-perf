# Compiling and specializing kernels

Learn how your Metal source becomes GPU machine code, and which source and pipeline choices change the result.

## Overview

Your source describes operations and memory rules. The compiler specializes those operations for a device, then chooses instructions, their order, and registers.

Optimize the compiled pipeline that your workload runs. An AIR call, a source-level vector, or an offline binary doesn't tell you the execution cost by itself.

![MSL source compiles to an AIR module, is packaged in a Metal library, and becomes a specialized pipeline together with runtime implementations. The pipeline runs on the GPU.](images/compilation.svg)

## Know what each representation shows

AIR is Apple's typed intermediate format between Metal source and machine code. The following table shows what you can learn from each stage:

| Representation | What it contains | What it can't tell you alone |
| --- | --- | --- |
| MSL `.metal` | Types, address spaces, control flow, and attributes | Final instruction count, schedule, or register use |
| Textual or binary AIR | Typed operations, intrinsics, target, and kernel metadata | A one-to-one mapping to physical instructions |
| `.metallib` | Versioned function and module metadata; payload depends on the compilation path | Correctness, efficiency, or a universal container layout |
| Specialized pipeline | Device-specific compilation, constants, and resource limits | Performance on other specializations or devices |
| Captured GPU executable | Code for an identified target and pipeline | The meaning of every encoding, or its throughput |

An *intrinsic* is an operation the compiler recognizes. An *ABI* specifies the argument types, address spaces, and result representation that its implementation expects. Match both: a familiar name doesn't make a guessed declaration valid. For a concrete example, see the [typed copy interface](async-copy.md#typed-copy-interface).

When a G17 pipeline links runtime code, this happens in the reference build:

1. Source function declarations select implementation members by name and declaration order.
2. The linker resolves additional dependencies, applies the target triple and layout, and prepares linkage.
3. One conditional path runs `AlwaysInlinerPass`, then `GlobalDCEPass`. A preservation path can keep functions.

So a runtime call in frontend AIR may not survive as a call, and it doesn't tell you a cost. Check the active path and the exact compiled pipeline.

Apple documents [precompiled shader libraries](https://developer.apple.com/documentation/metal/building-a-shader-library-by-precompiling-source-files) and [offline binary archives](https://developer.apple.com/documentation/metal/compiling-binary-archives-from-a-custom-configuration-script). An offline build explains a runtime pipeline only when its function specialization and pipeline state match.

## Choose source and pipeline controls

Start with controls in your source and pipeline descriptor. The following table shows what each one can change, and what to check afterward:

| Control | What it can change | What to check |
| --- | --- | --- |
| Function constants and templates | Remove unused paths; specialize shape, layout, alignment, and epilogues | Numerical tails, and a cache key that includes every constant |
| Tile shape and execution scope | Reuse, accumulator count, and cooperative distribution | Pipeline limits, registers, spills, and staging |
| Vector access and alignment | Address calculations and generated memory operations | Actual alignment, bounds, and emitted access behavior |
| Loop unrolling | Branch and address overhead, and independent work | Code size and live values; more unrolling can spill |
| Math mode and contraction | Reassociation, precision, and multiply/add fusion | Acceptable error, stated before you change options |
| Public SIMD matrix or MPP route | Operand preparation, runtime calls, and matrix lowering | The actual route, measured for the shape you need |

Keep compile time out of dispatch measurements. For comparisons that others can repeat, keep the source, constants, target, compiler version, and library identity.

### Constant memory and compile-time constants

An MSL `constant uint* parameters` argument selects read-only constant memory. The values you load from it can still change at runtime. Literals, templates, and function constants make values known while the compiler builds a specialization.

This matters for copies. Compile-time pitches, extents, and origins can select an inlined linear-copy implementation. Loading the same values through constant memory doesn't give you that specialization.

Specialize stable full-tile layouts, and include their values in the pipeline cache key. Keep a separately validated tail and bounds path for irregular tiles. Smaller compiled code is a possible reason for better performance, not proof of it: confirm the results are correct and time them under calibrated conditions.

### AIR metadata constraints

The following details apply to compiler `32023.921.6`. They aren't stable across versions.

| Property | Representation | Constraint |
| --- | --- | --- |
| Maximum workgroup size | `"max-work-group-size"` and `air.max_work_group_size` | Keep declarations consistent; the compiled pipeline determines legal launches |
| Loop unrolling | `llvm.loop.unroll.count` and the loop-unroll pass | Frontend loop structure isn't a final instruction count |
| Cooperative INT8 multiplication | `__tensorops_impl_matmul2d_op_run_cooperative_dv_i8_tg_i8_i32_v2` | INT32 partial products, scale application, and FP32 accumulation are separate operations |
| Packed INT4 operands | Nibble extraction and widening before INT8 matrix operations | Packed storage doesn't mean native INT4 multiplication |

Linking can remove or transform operations that compute cooperative-storage size, element validity, and coordinates. Seeing them in frontend AIR doesn't tell you about runtime calls, spills, or final code size.

### Loop-carried matrix accumulators

An accumulator that starts at zero in your source can become a loop-carried value. A compiler `phi` selects zero on entry and the previous partial sum on later iterations, so every iteration can use an accumulating matrix form.

Unrolling can expose the first iteration and give it a separate zero-accumulator form. Static instruction counts then describe different control flow for the same matrix work. Unrolling can also increase code size and live storage. An unchanged threadgroup allocation doesn't mean unchanged register demand.

For the accumulating and zero-accumulator encodings, see [matrix forms](instruction-set.md#matrix-operations).

## Participation-sensitive optimization

A *convergent* operation depends on which threads run it together. The `readnone` attribute describes memory access only. It doesn't make an operation that depends on active lanes safe to move out of its branch.

> **Important:** On M5 Max with compiler `32023.921.6`, some conditional SIMD and quad operations return incorrect results for partial masks. Test partial masks, not only full groups.

The following table shows how the failure happens:

| Stage | Verified behavior | What it means |
| --- | --- | --- |
| Source and store optimization | An input load followed by initial output storage permits output-store merging | Source order changes what the conditional block contains |
| `gpu-flattencfg` | Moves the active-lane operation out of the condition in the failing form | Lanes that the source excludes can take part |
| Result | `simd_is_first()`, selected half collectives, and selected quad operations return incorrect masked results | Correctness tests must cover partial masks |
| Reordered source and `-O0` controls | Pass the bounded tests | A passing control isn't a general workaround |

Changing the source can prevent branch flattening, but that isn't a general workaround either. The compiler's optimizer cost values aren't GPU cycles. For the participation limitation itself, see [Collective correctness](gpu-execution.md#keep-collectives-correct).

## Pick the right tool for each question

The following table matches common questions to a tool:

| Question | Tool | How to read the answer |
| --- | --- | --- |
| What operations did the frontend request? | `metal-perf air` | Typed AIR and runtime call trees; says nothing about throughput |
| Which source or inline contributes code? | `metal-perf extract`, `lines`, `inlines` with available debug data | Covers the extracted executable; missing debug data limits coverage |
| What resources does the compiled code use? | `metal-perf profile` and `shaders` | Per-shader instruction categories, temporary registers, and spills |
| Which resource limits execution? | `metal-perf counters` | Report counter units and sampling coverage with the result |
| Is a candidate faster? | `metal-perf ab run` | Separate, calibrated, and uninstrumented comparisons |

Check what the installed Apple tools support before you use them, as [Profiling compute kernels](profiling.md) describes. On the reference toolchain, `air-objdump` advertises AGX targets but can't print AGX3 instructions. `metal-objdump -d` can report a disassembler failure and still exit with zero, so read its diagnostic output as well as the exit status.

Numeric opcode IDs depend on the compiler build and the representation. One first-active instruction has ID 14977 in machine IR but canonical ID 14981 when the final bytes are decoded. Don't use metadata attached to the second ID to explain what an earlier optimizer could see. The [instruction reference](instruction-set.md) lists supported IDs and their scope.

### Program-count boundaries

A compiled kernel has several regions. The following table shows how to count each one:

| Region | Contents | How to count it |
| --- | --- | --- |
| Main entry | The kernel body, from its entry offset | Compare with statistics that are explicitly for main |
| Constant program | A separate preparation program or native prefix | Keep its instructions and registers separate from main |
| Padding or tail | Encoded padding, such as repeated `0600` words | Don't derive execution frequency or cost from its byte count |
| Complete native text | All regions in the executable text | Don't use it as the main-entry instruction count |

Static records, dynamic instructions, and profiler invocations are different quantities. Loop bodies can run many times, and separate programs can have different execution scopes.

### Constant-program preparation

A constant program prepares values before the kernel body runs. The reference G17 driver either copies its code range into the shader state-load stream or keeps its address. The setup code uses an inline threshold of 256 bytes, and tests the range size before it removes trailing NOP words:

| Setup condition | Prepared representation |
| --- | --- |
| Range at most 256 bytes and force-address flag clear | Inline bytes with trailing `0600` words removed |
| Larger range or force-address flag set | Program address; this path doesn't trim the tail |

This rule belongs to one build and isn't a public tuning control. Code size alone doesn't tell you which path the driver takes, because the supplied range and the flag also matter. Neither form tells you execution frequency, physical storage scope, or latency.

On the inline path, the unused address field can stay nonzero. Read the active representation together with its fields; a nonzero pointer alone doesn't mean the driver used the address path.

### Runtime implementation catalogs

Target-specific runtime modules supply implementations during linking and lowering. The SDK catalog and the driver catalog can differ, even when the library name is the same.

The reference driver catalog includes the two-dimensional copy helpers `read.noholes`, `read.edgeclamped.noholes`, and `read.withholes.v1` under `air.simdgroup_async_copy_2d.`. A catalog that has the one-dimensional helper may not have these.

- **An unresolved helper** can produce a message that suggests an architecture limitation. That message alone doesn't mean the hardware lacks support. The compiler, target, runtime catalog, and specialization must be compatible.
- **A private option setter** that accepts a value may not change emitted code or resource allocation. Inspect the compiled pipeline properties that the option should affect.

## See also

- [G17 instruction reference](instruction-set.md): native forms and register views
- [Calling private AGX intrinsics](private-intrinsics.md): operations that public MSL doesn't expose
- [Staging tiles in threadgroup memory](async-copy.md): how layout constants select a copy implementation
- [Profiling compute kernels](profiling.md): registers, spills, and counters
