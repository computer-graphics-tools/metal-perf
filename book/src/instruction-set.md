# G17 instruction reference

Look up the native instructions that a compiled shader uses, and learn what they can and can't tell you about its performance.

## Overview

Native instructions show which work a compiled shader performs. They don't tell you instruction latency, memory traffic, or GPU utilization by themselves. Read this page together with [compilation](compiler.md), the [execution model](gpu-execution.md), and [profiling](profiling.md).

Use native code to test a concrete explanation for a slow kernel: bounds-check overhead, duplicated loads, expanded scans, scalar accumulation, retry loops, or unnecessary conversions. Then confirm the effect with [calibrated comparisons](autotuning.md). Fewer static instructions alone don't prove a faster kernel.

The encodings and numerical forms on this page apply to the [reference configuration](evidence.md#reference-configuration), including compiler `32023.921.6` and the `g17s` and `g17d` profiles. The default encoding mode is 1, named `g17g-encodings`.

> **Important:** Numeric identifiers are implementation details. They aren't stable assembly mnemonics or public APIs.

## Learn the terms

A shader passes through several representations before it runs, and each one has its own identifiers.

![Metal source becomes typed AIR, machine instructions, and native shader bytes. A decoder turns the bytes back into readable instructions.](images/shader-translation.svg)

The following table lists the terms this page uses, and what each one leaves open:

| Term | Meaning | What it doesn't tell you |
| --- | --- | --- |
| AIR intrinsic | A typed operation in Metal's intermediate representation | A single physical instruction |
| Machine opcode | An identifier used during compiler passes | The identifier a byte decoder will choose later |
| MC opcode | The compiler's identifier for an encoded instruction form | A stable hardware mnemonic |
| Encoding family | A group of native bit layouts | One operation, one latency, or one execution unit |
| Register name | A view in the compiler's register model | Available physical capacity or shader residency |
| Exact byte round trip | Decoding and encoding reproduce the original bytes | Execution correctness or unique source operands |

The decoded opcode can be a canonical alternative to the compiler's earlier machine opcode. For example, a tested special-register read stays machine opcode 14977 through the machine passes, but its final bytes decode as 14981. The scope-predication metadata of the two differs, so the properties of 14981 can't explain which properties an earlier pass saw.

Packed IR bitcasts, shuffles, and subregister moves don't mean that values were numerically unpacked. Follow the complete operand path to interpret a conversion, rather than treating every frontend cast as arithmetic.

## Encoding and control flow

The following table shows the rules observed for native bytes:

| Property | Observed rule | Limit |
| --- | --- | --- |
| Instruction lengths | Even byte lengths from 2 through 24 occur in the format tables | A descriptor's nominal size of 8 isn't its native instruction length |
| Byte order | Encoded 16-bit words are emitted low byte first | Individual fields can span scattered bit positions |
| Padding | The NOP writer repeats `06 00`, a family-115 encoding | Other family-115 field combinations have no assigned meaning here |
| Profile | CPU subtypes 355 and 387 map to `g17s` and `g17d` | A container subtype alone does not identify a live dispatch |
| Operand reconstruction | Multiple compiler records can encode the same bytes | A matching record need not be the original record |
| Atomic flag preservation | A native MC conversion can omit a flag needed to preserve encoded bit 68 | The field's hardware meaning is unknown |

Three observed ten-byte relative branch forms measure their target from the byte offset of the current instruction:

```text
displacement = sign_extend_48(reconstructed_bits_1_through_47 << 1)
target       = current_instruction_offset + displacement
```

The reconstructed value is the packed 47-bit field, and the left shift supplies its omitted zero low bit. Don't add the instruction length, and don't scale by a halfword a second time.

| Encoding family | Compiler fixup name | Fixup kind | Validated form |
| --- | --- | ---: | --- |
| 3 | `b` | 144 | Relative form with instruction bit 61 clear |
| 15 | `bl` | 153 | Same displacement rule |
| 16 | `bn` | 162 | Same displacement rule |

The form with bit 61 set, indirect return targets, execution-mask effects, and reconvergence behavior aren't specified here. A branch target that lands on a decoded boundary is a structural check, not an execution trace.

## Register views

The compiler models whole and half registers that overlap. For `n` from 0 through 143, `Rn` and `RnL` use encoding value `2*n`, and `RnH` uses `2*n+1`. The operand form sets the width, so equal encoding values don't mean equal-width operands.

| Register view | Compiler ID | Encoding value | Relationship |
| --- | ---: | ---: | --- |
| `R0` | 106 | 0 | Whole-register view |
| `R0L` | 426 | 0 | Bits 0–15 of `R0` |
| `R0H` | 282 | 1 | Bits 16–31 of `R0` |
| `R1` | 107 | 2 | Does not overlap `R0` |
| `R1L` | 427 | 2 | Bits 0–15 of `R1` |
| `R1H` | 283 | 3 | Bits 16–31 of `R1` |

![Register R0 is 32 bits wide. R0L names its bits 0 to 15 and R0H its bits 16 to 31. R1 is the next register and does not overlap R0. The encoding values are 0, 1, 2, and 3.](images/register-views.svg)

`GPR16` contains 288 half-register names, and `GPR32` contains 144 whole-register names. These class sizes aren't physical allocation limits per thread. To learn what the registers of a shader cost, use pipeline statistics and occupancy measurements.

### Thread attributes

In isolated compiled programs, the following public attributes correlate with special-input encodings:

| Public value | Compiler register | Encoding |
| --- | --- | --- |
| Global position X/Y/Z | `SR_TP_IN_GRID_X/Y/Z` | 23/24/25 |
| Local position X/Y/Z | `SR_LOCAL_X/Y/Z` | 9/10/11 |
| Threadgroup position X/Y/Z | `SR_TG_X/Y/Z` | 26/27/28 |
| Threads per threadgroup X/Y/Z | `SR_TG_X/Y/Z_SIZE` | 17/18/19 |
| Linear local index | `SR_LIN_ID` | 13 |
| Lane index | `SR_SIMD_ELEM` | 7 |
| SIMD-group index | `SR_SIMD_GRP` | 6 |

For the reference uniform dispatch mapping, global coordinates satisfy `global = group * group_size + local`. The local linear index is `x + size_x * (y + size_y * z)`. Its quotient by 32 is the SIMD-group index, and its remainder is the lane index. Query the pipeline's execution width, because this mapping isn't a portable guarantee of lane order.

### Indexed source operands

Interpret each indexed operand representation separately:

| Representation | Observed behavior | Unresolved meaning |
| --- | --- | --- |
| Backend tag 4 | Whole-to-high-half rewrite increments its source index by one, supporting 16-bit index units | Physical storage bank, capacity, and arbitrary index contents |
| Backend tag 3, printed `u` | Raw index 12 with width 4 prints `u6`; index 8 with width 8 prints `{ u4, u5 }` | The prefix alone doesn't identify a memory space |
| Full grid dimensions | Compiled loads have byte displacements 0, 4, and 8 from register-pair bases | Driver-side identities of the preceding pointer inputs |

## Scalar integer operations

The following table links tested source expressions and their stored outputs to the native forms that produce the result. Inputs include boundary values, wraparound cases, signed and unsigned comparisons, and shift counts 0–31. The table doesn't assign a mnemonic to every instruction in each family.

| Expression or operation | MC opcode | Encoding family |
| --- | --- | --- |
| `a + b` | 11082 | 78 |
| `a - b` | 12592 | 101 |
| `a * b` | 11756, immediate addend 0 | 82 |
| `a * b + constant` | 11756, example addend 5 | 82 |
| `a * b + c` | 11757, register addend | 82 |
| AND / OR / XOR | 443 / 14496 / 17880 | 5 / 11 / 14 |
| Bitwise complement | 12115 | 92 |
| Left / logical-right / arithmetic-right shift | 15312 / 17166 / 16959 | 178 / 185 / 183 |
| Population count | 485 | 18 |
| Bit reversal | 14968 | 144 |
| Equality / less-than | 12387 with different conditions, followed by high-half clearing | Form-dependent |
| Unsigned minimum / maximum | 12300, conditions 9 / 10 | Form-dependent |
| Leading-zero count | Sequence 10891 → 12589 → 12288 | Multiple instructions |

One source expression can need several instructions, and a multiplication and an addition can share one native form. Count the compiled path to the result, including operand preparation and stores. A static instruction count isn't an estimate of cycles.

## SIMD operations

The active lanes are part of the input of a collective operation. Inside divergent control flow, a collective works on the lanes that are active at that point, as its API defines. A compiler transformation that changes this set can change the result without changing the arithmetic expression.

| Full-group operation | Core family | MC opcode or sequence |
| --- | ---: | --- |
| Unsigned sum | 155 | 17026 |
| Exclusive prefix sum | 155 | 17025 |
| Inclusive prefix sum | 155 | 17025 followed by addition |
| Unsigned minimum / maximum | 159 / 158 | 17066 / 17058 |
| Signed minimum / maximum | 157 / 156 | 17050 / 17042 |
| AND / OR / XOR reduction | 146 / 147 / 148 | 16982 / 17034 / 17074 |
| Broadcast / general shuffle | 170 | 15077 or 15078 |
| XOR shuffle | 171 | 15089 |
| Shuffle down / up | 176 / 177 | 15203 / 15215 |
| Rotate or fill down / up | 174 / 175 | 15155 / 15179 |
| Ballot / active mask | 173 | 15131 or 15128 |
| Half sum / minimum / maximum | Form-dependent | 16990 / 17020 / 17012 |

A source-level shuffle can need several native instructions, and a prefix product can expand into repeated shuffle and arithmetic sequences. Static code size doesn't tell you the latency.

### Active-lane count implementations

The following table shows how the reference compiler implements active-lane rank and count:

| Result | Reference implementation | Identifier |
| --- | --- | --- |
| Public prefix/sum of integer one | Integer scan/reduction | Family 155, MC 17025/17026 |
| Previous-valid count | Special-register read of `SR_PVSIMD` | Register encoding 34 |
| Total-valid count | Special-register read of `SR_TVSIMD` | Register encoding 36 |

The direct count-read form uses machine opcode 14977 and canonical native MC opcode 14981, family 145. In the reference masked forms, the previous and total counts correspond to active-lane rank and count. Arbitrary read modifiers and reconvergence behavior aren't specified. See [active lanes](gpu-execution.md#count-active-lanes).

Register encodings, machine opcodes, and encoding-family identifiers are separate namespaces. Don't depend on the private intrinsic interface in a portable kernel.

### Check collectives in divergent code

> **Important:** On compiler 32023.921.6, selected optimized conditional half, SIMD, and quad operations incorrectly include inactive lanes or identify the wrong active subset.

Exact matching compiled programs lose the branch in `gpu-flattencfg`. Test masked participation again after you change source order, dtype, or optimization settings. [Collective correctness](gpu-execution.md#keep-collectives-correct) defines the affected source shape and its constraints, and the [compiler reference](compiler.md#participation-sensitive-optimization) explains the transformation.

## Memory operations

Compiler memory descriptors model dependencies. They don't measure physical transactions.

In the general vector-memory path, the element size is 1, 2, or 4 bytes, and a four-bit component mask selects the number of elements. The modeled size is the element size multiplied by the mask's population count. Observed sizes include 3, 6, and 12 bytes.

| Compiler target-flag field | Modeled LLVM address space |
| --- | ---: |
| `0x400` | 1 |
| `0x800`, or override bit 26 set | 3 |
| `0xc00` | 0 |
| `0x1000` | 5 |
| Other field values | 4 |

Address-space numbers, load and store flags, and raw alignment fields don't identify cache levels, cache-line traffic, or physical alignment restrictions by themselves. Some opcodes carry load or store flags without entering the compiler's ordinary memory-descriptor path.

## Atomic operations

The following table shows the native form of each tested atomic operation:

| Tested atomic form | Family | MC opcode |
| --- | ---: | --- |
| Device integer update returning old value | 1 | 10962 |
| Device compare-exchange | 1 | 10963 |
| Device addition, tested constant address | 1 | 10966 |
| Device update with discarded result | 1 | 10914 |
| Threadgroup addition, varying / constant address | 2 | 12668 / 12666 |
| Device float addition | 1 | 10962, MC operation 12; decoded operation 11 |
| Device float subtraction | 1 plus scalar operation | Sign-bit XOR followed by float atomic addition |
| Threadgroup float addition | 2 plus scalar operations | Float addition and a compare-exchange retry loop |
| Non-returning unsigned 64-bit minimum / maximum | 1 | 10899, operation 4 / 6 |

For the tested forms, the integer operation selector has these values:

| Selector | Operation |
| --- | --- |
| 0 | Add |
| 1 | Subtract |
| 2 | Exchange |
| 3 | Compare-exchange |
| 4/5 | Unsigned/signed minimum |
| 6/7 | Unsigned/signed maximum |
| 8/9/10 | AND/OR/XOR |

Keep the following in mind when you read atomic code:

- **A discarded result can change the form.** The compiler can select a form with no destination. Other policy bits don't always clear: discarded exchange is a counterexample.
- **Source thread count isn't the executed atomic count.** Contended test results include code that selects lanes and distributes results.
- **Threadgroup float addition is a retry loop.** It can repeat under contention, so its source API name doesn't imply one native float-atomic instruction.

### Language support and ordering

The installed compiler accepts different atomic forms in Metal 4.0 and 4.1:

- **Device float atomic addition** is accepted in 4.0 and 4.1.
- **Threadgroup float atomic addition** is accepted in 4.1 and rejected in the tested 4.0 forms.
- **Atomic calls that combine non-relaxed order with memory flags** are accepted in 4.1 and rejected in the tested 4.0 forms.
- **Returning 64-bit fetch-min and fetch-add, and float fetch-min,** are rejected in both tested language modes.
- **An acquire load without memory flags** is also rejected in these tests.

The following table shows the code generated for ordered device-memory forms:

| Ordered device-memory form | Observed generated code |
| --- | --- |
| Acquire load | Fence after the load |
| Release store | Fence before the store |
| Acquire/release read-modify-write | Fences before and after |
| Explicit acquire fence, device scope | Family 4 / opcode 466, control `0xa6` |
| Explicit release fence, device scope | Family 4 / opcode 466, control `0xb8` |
| Explicit acq-rel or sequentially consistent fence, device scope | Family 4 / opcode 466, control `0xba` |

In the tested programs, explicit device-scope fences occur with device-memory flags. The tested thread, SIMD-group, and threadgroup scopes, relaxed order, and `mem_none` emit no corresponding explicit device fence. That doesn't mean the hardware has no ordering within those scopes.

Selected acquire/release and sequentially consistent forms generate identical code. Their API requirements still aren't interchangeable. Polling across groups also needs a guarantee of scheduling progress.

## Floating-point behavior

The tested float32 add, subtract, and atomic-add paths behave as follows:

- **Subnormal inputs and results** flush to signed zero.
- **Normal arithmetic** rounds to nearest, with ties to even.
- **Arithmetic NaNs** become the canonical value `0x7fc00000`.
- **Load, store, and exchange** preserve the tested bit patterns.
- **Compare-exchange** compares those bit patterns, including zero signs and NaN payloads.

| Float32 bit-pattern example | Observed result |
| --- | --- |
| `00000001 + 00800000` | `00800000`, rather than gradual-underflow result `00800001` |
| `00800001 + 80800000` | `00000000` |
| `80000001 + 80000001` | `80000000` |
| `7fc12345 + 3f800000` | `7fc00000` |
| `7f7fffff + 7f7fffff` | `7f800000` |

The tested safe, strict, and no-fast-math controls emit identical bytes and results for plain addition and subtraction. Safe math therefore doesn't imply gradual underflow on this target. These observations are limited to the tested cases, and arithmetic on signaling NaNs isn't portable.

### FP8 conversion

The reference typed pack and unpack forms have the following conversion modes. They don't define general FP8 arithmetic, or how every MSL expression is lowered.

| Immediate mode | Format | Reference pack overflow behavior |
| --- | --- | --- |
| 97 (`0x61`) | E4M3FN | Unsaturated |
| 98 (`0x62`) | E5M2 | Unsaturated |
| 113 (`0x71`) | E4M3FN | Saturates to signed maximum finite |
| 114 (`0x72`) | E5M2 | Saturates to signed maximum finite |

Pack places input component 0 in bits 0-7 and component 1 in bits 8-15. Unpack component 0 reads the low byte, and component 1 reads the high byte.

Finite conversions match nearest-even rounding. The following table shows the special values:

| Case | E4M3FN | E5M2 |
| --- | --- | --- |
| Tested NaNs pack to | `0x7f` | `0x7e` |
| Unsaturated infinity | Signed NaN | Signed infinity |
| Saturated maximum finite codes | `0x7e/0xfe` | `0x7b/0xfb` |

NaNs that you unpack become FP32 `0x7fc00000`.

Rounding happens before the overflow check. E4M3FN 464 rounds to 448, while its next larger FP32 value becomes NaN in unsaturated mode. E5M2 61,440 rounds to infinity, while its next smaller FP32 value rounds to 57,344.

| Native conversion form | Observed encoding |
| --- | --- |
| Pack | Family 120, tested length 12 bytes; selected MC IDs 14539–14547 |
| Unpack | Family 194, tested length 10 bytes; selected MC IDs 17737–17740 and 17745–17748 |
| Pack mode bits 0 / 1 / 4 | Instruction bits 86 / 94 / 87 |
| Unpack mode bits 0 / 1 | Instruction bits 73 / 70 |

Saturated pack programs also contain additional instructions and field changes, so you can't assign the saturation of the whole program to bit 87 alone. Safe-math conversion programs still declare denormal flushing. FP32 subnormal inputs that become FP8 zero don't show whether they were flushed or rounded to the same zero.

## Matrix operations

Public 8×8 SIMD-group operations and MPP can generate different native families for the same 16×16×16 numerical product. The source route, input representation, accumulator placement, and output placement all matter.

| Tested source route | Family / MC opcode | Native format operands |
| --- | --- | --- |
| Public 8×8 SIMD-group matrix tiles | 56 / 2884 and 2886 | Form-dependent |
| MPP FP16 × FP16 → float32, zero matrix accumulator | 64 / 5698 | `0x2`, `0x2` |
| MPP BF16 × BF16 → float32, zero matrix accumulator | 64 / 5698 | `0x3`, `0x3` |
| MPP INT8 × INT8 → int32, zero matrix accumulator | 77 / 11189 | `0x4b`, `0x4b` |
| MPP UINT8 × UINT8 → int32, zero matrix accumulator | 77 / 11189 | `0xb`, `0xb` |
| MPP FP16 × INT8 → float32 | 64 / 5698 | Integer input converted to half; `0x2`, `0x2` |
| MPP floating product with loaded cooperative C | 64 / 5697 | Tested FP16/BF16 and converted mixed inputs |
| MPP integer product with loaded cooperative C | 77 / 11188 | Tested signed/unsigned INT8 inputs |
| MPP strict FP32 × FP32 → FP32, loaded cooperative C | 56 / 2864 | 8×8 float matrix form |
| MPP relaxed FP32 × FP32 → FP32, loaded cooperative C | 64 / 5689 | `0x1`, `0x1`; bounded precision behavior below |

For the tested FP16 operands, transposition adds `0x20` to the corresponding format operand: left-only `0x22,0x2`, right-only `0x2,0x22`, and both `0x22,0x22`. Signed and unsigned INT8 formats differ by `0x40`. These are validated combinations, not a list of every legal flag.

### Check where the sum accumulates

A multiply-accumulate mode in the source doesn't guarantee a nonzero native matrix accumulator:

- **Device destination:** In the tested programs, the matrix instruction receives zero. Separate scalar additions combine its result with the previous destination.
- **Loaded cooperative C:** These programs use the accumulating forms in the table. Their numerical results and exact matching compiler outputs are verified.
- **Constant or zero cooperative C:** These programs pass numerical checks, but their alternate compiler outputs don't match exactly.

The FP16, BF16, and integer tests use 16×16×16 products and small, exactly representable values. They distinguish routes and formats. They don't show accuracy for arbitrary values, latency, accelerator throughput, or saturation. When you compare routes, measure preparation, matrix work, and output conversion together. See [matrix operations](matmul.md) for kernel design.

### Strict and relaxed FP32

The reference 16×32×16 product with a loaded cooperative accumulator compiles to these forms:

| Property | Strict | Relaxed |
| --- | --- | --- |
| Matrix forms | Sixteen family-56 / MC 2864 forms | Two family-64 / MC 5689 forms |
| Length per form | 14 bytes | 10 bytes |

These are static code properties, not a throughput ratio.

For selected finite inputs, the behavior of the relaxed forms is consistent with clearing the low 13 FP32 fraction bits of both multiplicands toward zero while keeping the loaded FP32 accumulator. This differs from conversion to FP16, whose exponent range is narrower.

This reference doesn't define accumulator precision, association, exceptional values, or rounding for every case. Set a numerical error limit before you use relaxed matrix precision. BF16 input storage doesn't by itself permit reduced precision for FP32 intermediates.

## Copy operations

The reference mode-0 two-dimensional FP32 implementation uses lane-participation loops, masked global vector loads, and threadgroup vector stores. Views that are contiguous at compile time can select an included one-dimensional implementation. Non-unit strides can select scalar masked accesses.

Instruction counts for the whole text include separate program regions and padding. The event and wait source form doesn't identify a separate engine, copy and compute overlap, or a physical transaction count.

[Async copy and staging](async-copy.md) defines the typed interface, layout selection, [signed origins](async-copy.md#signed-origins), [participation constraints](async-copy.md#conditional-copy-participation), [remainder masks](async-copy.md#vector-remainders), and event representation.

## Unknown limits

The following table lists what native code can't tell you, and the evidence that a usable performance model needs:

| Unknown | Evidence needed |
| --- | --- |
| Instruction latency and issue rate | Dependency-chain and independent-chain timings with matching native forms |
| Physical register capacity and residency | Resource sweeps with supported occupancy data; so far [residency at a few register counts](counter-architecture.md#know-the-occupancy-limits) |
| Cache/bank mapping and transaction granularity | Controlled address/layout experiments with attributed traffic counters |
| Matrix execution scheduling and peak useful throughput | Route-specific positive controls and operation accounting |
| Copy overlap | Same numerical work with explicit synchronization and uninstrumented comparisons |
| All-schedules memory ordering and forward progress | Applicable API guarantees plus tests that can distinguish competing models |
| Unobserved encodings and physical storage meanings | Independent form-specific evidence; numeric labels alone are insufficient |

## See also

- [Compiling and specializing kernels](compiler.md): how source becomes a specialized pipeline.
- [Threads, SIMD groups, and memory](gpu-execution.md): active lanes, barriers, and dispatch rules.
- [Multiplying matrices efficiently](matmul.md): how to choose a matrix route.
- [GPU metric reference](gpu-metrics.md): what runtime counters measure.
