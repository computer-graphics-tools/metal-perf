# Calling private AGX intrinsics

Reach GPU operations that public Metal doesn't expose, and confirm that they still work after each toolchain update.

## Overview

The Metal compiler lowers AIR to machine code through LLVM intrinsics named `llvm.agx*`. They aren't part of the Metal Shading Language. Apple's own runtime libraries call some of them directly. Your kernel can call them too, when its build links a small LLVM IR module that declares them.

They give you operations that public MSL doesn't have:

- 16×16×16 and 16×8×16 matrix multiplications on the MXU, which Apple's documentation calls the Neural Accelerator, with operand-transpose and signedness flags
- Loads and stores with an explicit cache policy
- Masked loads and stores
- Packed small-integer and FP8 conversions

> **Important:** These intrinsics are undocumented and unsupported. Names, signatures, and lowering can change with any toolchain. Everything on this page applies to Metal toolchain 27.2.47 (compiler `metalfe-32023.922.4`). Check it again after a toolchain update.

## Inventory

The intrinsic table is in the versioned `metal-as` (`usr/metal/<version>/bin/air-as`; the `/usr/bin` binary is a dispatcher). List the symbol strings in that binary, and use `metal-perf air` to verify the instructions that compiled libraries contain. The table has four families:

| Family | Names | Contents |
| --- | ---: | --- |
| `llvm.agx.` | 569 | Sampling (`smp`, `smpw`: 540 names), sampler and texture state, bounds checks, cache-controlled generic loads and stores |
| `llvm.agx1.` | 280 | Interpolation (`itr`, `itrproj`), image block writes, texture reads, pixel and vertex helpers |
| `llvm.agx2.` | 631 | Image block writes, sampling, SIMD and quad operations, math (`rcp`, `sinc`, `powrd`), cache-controlled loads and stores, packing |
| `llvm.agx3.` | 169 | MXU matrix operations, cache-controlled global memory, masked memory, packing, ray tracing, mesh and MSAA helpers |

The family number isn't a GPU generation that the public API names. Before you call an `agx3` intrinsic, use the runtime check in [Call an intrinsic from a kernel](#call-an-intrinsic-from-a-kernel).

## Check a signature

The LLVM verifier in `metal-as` checks every call of a known intrinsic against its definition, and reports the first mismatch. Use its message to correct your declaration:

| Verifier message | What it means |
| --- | --- |
| `Intrinsic has incorrect return type!` | The return type you tried is wrong |
| `Intrinsic has incorrect argument type!` | The last parameter type you tried is wrong |
| `Callsite was not defined with variable arguments!` | The types so far match; more parameters follow |
| `Attribute after last parameter!` | The definition marks a later parameter `immarg`; the call-site message decides |
| No message | The signature is complete |

Test candidate LLVM IR stubs with the versioned `air-as` or `xcrun metal-as`. Inspect the verified assembly or IR with `xcrun metal-objdump`, and look at working Apple calls with `metal-perf air <library>`.

On `agx3`, `metal-as` can hang when you declare `load.with.emask` or `store.with.emask` without parameters. Read those signatures from Apple's runtime libraries (`libTensorOps.rtlib`) instead.

### Selected signatures

The overloaded parts of these intrinsics take a mangled name suffix, as in `llvm.agx3.fgemm16x16x16.v8bf16.v8bf16` or `llvm.agx3.load.with.cachectl.global.v4i32.p1v4i32`. In the following table, MMA means matrix multiply-accumulate:

| Declaration | Use |
| --- | --- |
| `<8 x float> @llvm.agx3.fgemm16x16x16(A, i32, B, i32, <8 x float>)` | 16×16×16 float MMA; `A` and `B` are each `<8 x half>`, `<8 x bfloat>` or `<8 x float>`, in any combination |
| `<4 x float> @llvm.agx3.fgemm16x8x16(A, i32, B, i32, <4 x float>)`, `fgemm8x16x16` | Half-height and half-width float tiles |
| `<8 x i32> @llvm.agx3.igemm16x16x16(i64, i32 immarg, i64, i32 immarg, <8 x i32>)` | 16×16×16 8-bit integer MMA, eight 8-bit values per lane in each `i64`; `.sat` saturates the accumulator; `convergent nounwind readnone` |
| `<4 x i32> @llvm.agx3.igemm16x8x16(i64, i32 immarg, i32, i32 immarg, <4 x i32>)`, `igemm8x16x16(i32, …, i64, …)` | Half tiles; the narrow operand is an `i32` |
| `@llvm.agx3.load.with.cachectl.global(T addrspace(1)*, i16)` | Global load with a cache policy; overloaded value and pointer type |
| `void @llvm.agx3.store.with.cachectl.global(T addrspace(1)*, V, i16)` | Global store with a cache policy |
| `@llvm.agx3.wide.load.with.emask.and.cachectl.global(i8 addrspace(1)*, i16, i16, i16, i16)` | Masked wide load with a cache policy |
| `i16 @llvm.agx3.pack.4xi4.v4f16(i16 immarg, <4 x half>)`, `pack.2xi8.v2f16`, `pack.hfp8(i16 immarg, float, float)` | Float to packed 4-bit, 8-bit, and FP8 |
| `<4 x half> @llvm.agx3.unpack.4xi4.v4f16(i16 immarg, i16)`, `unpack.2xi8.v2f16`, `unpack.hfp8.bf16`, `unpack.hfp8.f32` | Packed 4-bit, 8-bit, and FP8 to float |
| `void @llvm.agx3.allocate.mxu(i16 immarg, i1 immarg)`, `void @llvm.agx3.deallocate.mxu()` | MXU resource allocation around matrix code |
| `i32 @llvm.agx3.shfl(i32, i32)`, `i32 @llvm.agx3.vsel(i16, i32, i32)`, `wide.vsel(…, i16 immarg)` | Lane shuffle and select |
| `void @llvm.agx3.yield(i16)`, `void @llvm.agx3.elastic.barrier(i16)`, `void @llvm.agx3.wait.fence(i16)` | Scheduling and synchronization hints |

The following table lists the flag values that working code uses:

| Operand | Values | Evidence |
| --- | --- | --- |
| `fgemm` operand flag | `1` transposed, `0` not; kernels pass A untransposed and B transposed | Kernel results match a CPU reference |
| Cache policy (`i16`) | `0` cached, `1` bypass L1, `3` bypass L1 and L2 | `3` used in kernels whose results match a CPU reference; `1` not exercised |
| `igemm` operand flag | `2 × signed + transposed` | Encoded in generated wrappers; not exercised by a tested kernel |

### Accumulator lane layout

For `fgemm16x16x16` with B transposed, lane `l` holds element `e` (0–7) of the 16×16 accumulator at:

- **Row:** `((l & 16) >> 2) + ((l >> 1) & 3) + (e / 4) × 8`
- **Column:** `(l & 8) + (l & 1) × 4 + e % 4`

![The 16 by 16 accumulator of fgemm16x16x16. Each lane holds two strips of four elements, eight rows apart. Lane 5 holds columns 4 to 7 of rows 2 and 10.](images/accumulator-lanes.svg)

Each lane supplies the A and B operands for the same row index `r = ((l & 16) >> 2) + ((l >> 1) & 3)` and for `r + 8`: four K values of each row. The K values that a lane supplies only have to agree between A and B, because the product sums over K.

## Find where Apple calls them

`metal-perf air` counts `llvm.agx*` calls next to `air.*` ones. It also reads the toolchain's runtime libraries in `usr/metal/<version>/lib/applegpu-nt/*.metallib`, which store bitcode modules back to back instead of using the metallib container. The following table shows what Apple's libraries call:

| Library | Calls |
| --- | --- |
| `MetalPerformancePrimitives.framework/…/libTensorOps.rtlib` | `edgecheck` (21,854 sites) and `load`/`store.with.emask.{global,local}` in 1-, 2-, and 4-element `i8`, `i16`, and `i32` forms: the masked tile edges of TensorOps |
| `applegpu-nt/runtime.gen18.metallib` | `agx2.rcp.f32`, `agx2.sinc.f32`, `agx3.f32setexp`, `agx3.f32ilogb`, `agx2.previous/total.simd.valid.count`: math and SIMD-participation helpers |
| `applegpu-nt/tensor.metallib` | `agx3.edgecheck` |

The TensorOps declarations give you the masked memory signatures that the verifier can't check. One example is `<4 x i32> @llvm.agx3.load.with.emask.global.v4i32(i8 addrspace(1)*, i16, i16, i16)`.

## Call an intrinsic from a kernel

Your build reaches an intrinsic through the linker:

1. Declare a C++ function template per operation in a header, without a body, for example `template <bool TransposeA, bool TransposeB, typename A, typename B> F32x8 fgemm16x16x16(A, B, F32x8) __attribute__((convergent, const));`. Kernels call it like any function.
2. Compile a probe kernel that instantiates every specialization the build supports with `xcrun metal -S -emit-llvm`. Read the mangled names of the calls from the output.
3. Write a textual LLVM IR module that defines each mangled name as an `alwaysinline` function. Its body converts the operands (for example, `bitcast <2 x i32> to i64`) and calls the intrinsic with the flags as constants. Add `declare` lines, and the `air.version`, `air.language_version`, and module-flag metadata of the target.
4. Archive the module with `xcrun metal --emit-static-lib -x ir module.ll -o intrinsics.metalar`. Pass the archive to every kernel compile after `-x none`. The linker resolves the declarations, and the `AlwaysInlinerPass` removes the wrappers.

Guard each call with a device check that the backend resolves for the target GPU, and keep a public fallback:

```metal
if (__metal_supports_family(1009)) {   // MTLGPUFamilyApple9
  return load_cache_control_agx3<Policy>(p);
} else {
  return Policy == CachePolicy::Cached ? *p : __builtin_nontemporal_load(p);
}
```

Matrix intrinsics also need a GPU with an MXU, so select those kernels on the host. If a later toolchain changes a signature, the verifier rejects the archive at build time. You get an error, not a silent change.

## Translate offline for one GPU

The AGX lowering is in `usr/metal/<version>/lib/libapplegpu-nt.dylib`, which `applegpu-nt` loads for each target. To list its plugins and architectures, run `applegpu-nt -i`. The library names:

- The matrix units: `G17UnitMXU` and `G18UnitMXU`
- The scheduling classes of the GEMM instructions: `WriteGEMM_<n>_<m>_ReadTEC_…`
- About 70 `AGC_*` environment switches

In the GEMM lowering, a 2-bit field of an operand flag maps to a destination size of 2, 1, or 4. The unit isn't known. Any other value is a compiler error.

To translate for one GPU, use a pipeline script that names the library by `label`:

```sh
xcrun metal-tt -arch applegpu_g17p -macos-version-min 27.0 lib.metallib pipelines.mtlp-json -o lib.g17p.metallib
applegpu-nt -arch applegpu_g17p -platform_version macos 27.0 27.0 -sysroot / lib.metallib -N pipelines.mtlp-json -mllvm -print-after-all -o out.bin
```

`-print-after-all` prints only the AIR passes. The AGX lowering runs inside the plugin, which rejects LLVM options that you pass with `-mtranslator`. To keep the GPU executable of each pipeline, add `-save-temps`.

## Validate a new intrinsic

1. List the intrinsic symbol strings in the versioned `usr/metal/<version>/bin/air-as` (`strings` with regex `llvm\.agx`). For static register and spill analysis, use `metal-perf shader --arch <arch>`.
2. Look for real calls in Apple libraries with `metal-perf air <library> --top 200`. Read flag constants and operand preparation from the callers with `--function` and `--dump`.
3. Compare every new intrinsic with a CPU reference. Make the outputs large enough that a wrong result exceeds the tolerance.
4. Measure it with interleaved A/B runs.

## Performance observations

The following observations come from the comments of one fused mixture-of-experts kernel. They weren't reproduced with A/B runs here.

| Observation | Source |
| --- | --- |
| Hoisting all loads of a K-slice ahead of an unbroken run of `fgemm16x16x16` calls was faster than issuing them in pairs; pairs ran about 1.8× slower | Kernel author's measurement |
| Weights read once per dispatch were loaded with `BypassL1L2`, leaving L1 and L2 to reused activations | Kernel design; no isolated measurement |
| Widening a `uint4` of `bfloat` values as two `bfloat4` halves beat one eight-wide vector by 0.3–0.6 µs | Kernel author's measurement |

## See also

- [Compiling and specializing kernels](compiler.md): AIR, linking, and lowering
- [Multiplying matrices efficiently](matmul.md): the public routes to try first
- [G17 instruction reference](instruction-set.md): native matrix and memory forms
- [Comparing kernel performance](autotuning.md): interleaved A/B runs
