# Private AGX intrinsics

The Metal compiler lowers AIR to machine code through LLVM intrinsics named `llvm.agx*`. They are not part of the Metal Shading Language. Apple's own runtime libraries call some of them directly, and a kernel can call them too when its build links a small LLVM IR module that declares them. They expose operations that public MSL does not: 16×16×16 and 16×8×16 matrix multiplications on the MXU with operand-transpose and signedness flags, loads and stores with an explicit cache policy, masked loads and stores, and packed small-integer and FP8 conversions.

They are undocumented and unsupported. Names, signatures and lowering can change with any toolchain. Everything below applies to Metal toolchain 27.2.47 (compiler `metalfe-32023.922.4`) and must be re-checked after a toolchain update.

## Inventory

`metal-perf intrinsics` lists the names spelled out in the intrinsic table inside the versioned `metal-as` (`usr/metal/<version>/bin/air-as`; the `usr/bin` binary is a dispatcher without the table).

| Family | Names | Contents |
| --- | ---: | --- |
| `llvm.agx.` | 569 | Sampling (`smp`, `smpw`: 540 names), sampler and texture state, bounds checks, cache-controlled generic loads and stores |
| `llvm.agx1.` | 280 | Interpolation (`itr`, `itrproj`), image block writes, texture reads, pixel and vertex helpers |
| `llvm.agx2.` | 631 | Image block writes, sampling, SIMD and quad operations, math (`rcp`, `sinc`, `powrd`), cache-controlled loads and stores, packing |
| `llvm.agx3.` | 169 | MXU matrix operations, cache-controlled global memory, masked memory, packing, ray tracing, mesh and MSAA helpers |

The family number is not a GPU generation the public API names. Use the runtime check below before calling an `agx3` intrinsic.

## Recovering signatures

The table holds names only. Signatures come from the LLVM verifier inside `metal-as`, which checks every call of a known intrinsic against its definition and reports the first mismatch:

| Verifier message | Meaning for the probe |
| --- | --- |
| `Intrinsic has incorrect return type!` | The tried return type is wrong |
| `Intrinsic has incorrect argument type!` | The last tried parameter type is wrong |
| `Callsite was not defined with variable arguments!` | The types so far match; more parameters follow |
| `Attribute after last parameter!` | The definition marks a later parameter `immarg`; the call-site message decides |
| No message | The signature is complete |

`metal-perf intrinsics --signatures` finds the return type, then each parameter in order, by assembling one probe per candidate type for all pending names at once. A slot that accepts several candidates is overloaded. Because a slot probed before the parameter count is known can accept types that the complete call rejects, every overloaded slot is retried with the other slots fixed; the remaining set prints in braces, or as `any` when it is wide. A final round trip through `metal-objdump` adds `immarg` markers and function attributes.

```sh
metal-perf intrinsics --pattern '^llvm\.agx3\.' --signatures
```

On the reference toolchain this solves about 120 of the 169 `agx3` names in about five minutes. The rest need types outside the candidate set (sampler, ray and payload structures), and `metal-as` hangs on the `load.with.emask` and `store.with.emask` names when they are declared without parameters; the tool bisects those out after `--timeout` seconds. Their signatures are visible in Apple's own code instead (below).

### Selected signatures

Overloaded slots of these intrinsics take a mangled name suffix, as in `llvm.agx3.fgemm16x16x16.v8bf16.v8bf16` or `llvm.agx3.load.with.cachectl.global.v4i32.p1v4i32`.

| Declaration | Use |
| --- | --- |
| `<8 x float> @llvm.agx3.fgemm16x16x16(A, i32, B, i32, <8 x float>)` | 16×16×16 float MMA; `A` and `B` are each `<8 x half>`, `<8 x bfloat>` or `<8 x float>`, in any combination |
| `<4 x float> @llvm.agx3.fgemm16x8x16(A, i32, B, i32, <4 x float>)`, `fgemm8x16x16` | Half-height and half-width float tiles |
| `<8 x i32> @llvm.agx3.igemm16x16x16(i64, i32 immarg, i64, i32 immarg, <8 x i32>)` | 16×16×16 8-bit integer MMA, eight 8-bit values per lane in each `i64`; `.sat` saturates the accumulator; `convergent nounwind readnone` |
| `<4 x i32> @llvm.agx3.igemm16x8x16(i64, i32 immarg, i32, i32 immarg, <4 x i32>)`, `igemm8x16x16(i32, …, i64, …)` | Half tiles; the narrow operand is an `i32` |
| `@llvm.agx3.load.with.cachectl.global(T addrspace(1)*, i16)` | Global load with a cache policy; overloaded value and pointer type |
| `void @llvm.agx3.store.with.cachectl.global(T addrspace(1)*, V, i16)` | Global store with a cache policy |
| `@llvm.agx3.wide.load.with.emask.and.cachectl.global(i8 addrspace(1)*, i16, i16, i16, i16)` | Masked wide load with a cache policy |
| `i16 @llvm.agx3.pack.4xi4.v4f16(i16 immarg, <4 x half>)`, `pack.2xi8.v2f16`, `pack.hfp8(i16 immarg, float, float)` | Float to packed 4-bit, 8-bit and FP8 |
| `<4 x half> @llvm.agx3.unpack.4xi4.v4f16(i16 immarg, i16)`, `unpack.2xi8.v2f16`, `unpack.hfp8.bf16`, `unpack.hfp8.f32` | Packed 4-bit, 8-bit and FP8 to float |
| `void @llvm.agx3.allocate.mxu(i16 immarg, i1 immarg)`, `void @llvm.agx3.deallocate.mxu()` | MXU resource allocation around matrix code |
| `i32 @llvm.agx3.shfl(i32, i32)`, `i32 @llvm.agx3.vsel(i16, i32, i32)`, `wide.vsel(…, i16 immarg)` | Lane shuffle and select |
| `void @llvm.agx3.yield(i16)`, `void @llvm.agx3.elastic.barrier(i16)`, `void @llvm.agx3.wait.fence(i16)` | Scheduling and synchronization hints |

Flag values used by working code:

| Operand | Values | Evidence |
| --- | --- | --- |
| `fgemm` operand flag | `1` transposed, `0` not; kernels pass A untransposed and B transposed | Kernel results match a CPU reference |
| Cache policy (`i16`) | `0` cached, `1` bypass L1, `3` bypass L1 and L2 | `3` used in kernels whose results match a CPU reference; `1` not exercised |
| `igemm` operand flag | `2 × signed + transposed` | Encoded in generated wrappers; not exercised by a tested kernel |

For `fgemm16x16x16` with B transposed, lane `l` holds element `e` (0–7) of the 16×16 accumulator at row `((l & 16) >> 2) + ((l >> 1) & 3) + (e / 4) × 8` and column `(l & 8) + (l & 1) × 4 + e % 4`. Each lane supplies the A and B operands for the same row index `r = ((l & 16) >> 2) + ((l >> 1) & 3)` and for `r + 8`: four K values of each row. Which K values a lane supplies only has to agree between A and B, because the product sums over K.

## Where Apple calls them

`metal-perf air` counts `llvm.agx*` call sites next to `air.*` ones. It also reads the toolchain's runtime libraries in `usr/metal/<version>/lib/applegpu-nt/*.metallib`, which store bitcode modules back to back instead of using the metallib container.

| Library | Calls |
| --- | --- |
| `MetalPerformancePrimitives.framework/…/libTensorOps.rtlib` | `edgecheck` (21,854 sites) and `load`/`store.with.emask.{global,local}` in 1-, 2- and 4-element `i8`, `i16` and `i32` forms: the masked tile edges of TensorOps |
| `applegpu-nt/runtime.gen18.metallib` | `agx2.rcp.f32`, `agx2.sinc.f32`, `agx3.f32setexp`, `agx3.f32ilogb`, `agx2.previous/total.simd.valid.count`: math and SIMD-participation helpers |
| `applegpu-nt/tensor.metallib` | `agx3.edgecheck` |

The TensorOps declarations give the masked memory signatures that the verifier probe cannot reach, for example `<4 x i32> @llvm.agx3.load.with.emask.global.v4i32(i8 addrspace(1)*, i16, i16, i16)`.

## Calling them from a kernel

A build reaches them through the linker:

1. Declare a C++ function template per operation in a header, without a body, for example `template <bool TransposeA, bool TransposeB, typename A, typename B> F32x8 fgemm16x16x16(A, B, F32x8) __attribute__((convergent, const));`. Kernels call it like any function.
2. Compile a probe kernel that instantiates every specialization the build supports with `xcrun metal -S -emit-llvm`, and read the mangled names of the calls from the output.
3. Write a textual LLVM IR module that defines each mangled name as an `alwaysinline` function whose body converts the operands (for example `bitcast <2 x i32> to i64`) and calls the intrinsic with the flags as constants. Add `declare` lines and the `air.version`, `air.language_version` and module-flag metadata of the target.
4. Archive the module with `xcrun metal --emit-static-lib -x ir module.ll -o intrinsics.metalar`, and pass the archive to every kernel compile after `-x none`. The linker resolves the declarations, and the `AlwaysInlinerPass` removes the wrappers.

Guard each call with a device check that the backend resolves for the target GPU, and keep a public fallback:

```metal
if (__metal_supports_family(1009)) {   // MTLGPUFamilyApple9
  return load_cache_control_agx3<Policy>(p);
} else {
  return Policy == CachePolicy::Cached ? *p : __builtin_nontemporal_load(p);
}
```

Matrix intrinsics additionally require a GPU with an MXU; select those kernels on the host. If a later toolchain changes a signature, the verifier rejects the archive at build time: the failure is loud, not silent.

## Inside the backend

The lowering lives in `usr/metal/<version>/lib/libapplegpu-nt.dylib`, which `applegpu-nt` loads per target (`applegpu-nt -i` lists plugins and architectures). Its strings name the matrix units (`G17UnitMXU`, `G18UnitMXU`), the scheduling classes of the GEMM instructions (`WriteGEMM_<n>_<m>_ReadTEC_…`) and about 70 `AGC_*` environment switches. In IDA, the function that references `Unexpected size for gemm_cop.dst` reads a 2-bit field of an operand flag and maps it to a destination size of 2, 1 or 4 (the unit is not established); any other value is a compiler error.

Offline translation for one GPU shows only the AIR passes. With a pipeline script that names the library by `label`:

```sh
xcrun metal-tt -arch applegpu_g17p -macos-version-min 27.0 lib.metallib pipelines.mtlp-json -o lib.g17p.metallib
applegpu-nt -arch applegpu_g17p -platform_version macos 27.0 27.0 -sysroot / lib.metallib -N pipelines.mtlp-json -mllvm -print-after-all -o out.bin
```

`-print-after-all` prints only the AIR passes; the AGX lowering runs inside the plugin, which rejects LLVM options passed with `-mtranslator`. `-save-temps` keeps the per-pipeline GPU executables.

## Finding more

1. List candidate names: `metal-perf intrinsics --pattern <regex>`.
2. Recover their signatures: `metal-perf intrinsics --pattern <regex> --signatures`.
3. Look for real call sites in Apple libraries with `metal-perf air <library> --top 200`, and read flag constants and operand preparation from the callers with `--function` and `--dump`.
4. For semantics the IR cannot show, open the backend library's arm64 slice (`lipo -thin arm64`) in IDA through REA, start from strings next to the operation name, and follow their references into the lowering and encoding functions.
5. Validate every new intrinsic against a CPU reference with outputs large enough that a wrong result exceeds the tolerance, then measure it with interleaved A/B runs.

## Performance observations

These observations come from the comments of one fused mixture-of-experts kernel. They were not reproduced with A/B runs here.

| Observation | Source |
| --- | --- |
| Hoisting all loads of a K-slice ahead of an unbroken run of `fgemm16x16x16` calls was faster than issuing them in pairs; pairs ran about 1.8× slower | Kernel author's measurement |
| Weights read once per dispatch were loaded with `BypassL1L2`, leaving L1 and L2 to reused activations | Kernel design; no isolated measurement |
| Widening a `uint4` of `bfloat` values as two `bfloat4` halves beat one eight-wide vector by 0.3–0.6 µs | Kernel author's measurement |
