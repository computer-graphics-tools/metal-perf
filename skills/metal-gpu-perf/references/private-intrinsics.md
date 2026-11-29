# Private `llvm.agx*` intrinsics

Use this when public MSL cannot express an operation the hardware has: MXU tile multiplies with
explicit transpose and signedness, loads and stores with a cache policy, masked memory operations,
or packed 4-bit, 8-bit and FP8 conversions. The book chapter `book/src/private-intrinsics.md` holds
the signatures, flag values, lane layout and the linking recipe. These intrinsics are unsupported:
re-run the steps below after every toolchain update.

## Find and type them

1. `metal-perf intrinsics --pattern '<regex>'` lists names from the intrinsic table of the versioned
   `metal-as`. Families: `llvm.agx.` (sampling), `llvm.agx1.`, `llvm.agx2.`, `llvm.agx3.` (MXU,
   cache control, masked memory).
2. `metal-perf intrinsics --pattern '<regex>' --signatures` recovers each return type and
   parameter from the verifier in `metal-as`. Overloaded slots print as `{a | b}` or `any` and need
   a mangled name suffix (`.v8bf16.v8bf16`, `.v4i32.p1v4i32`). Lines ending in `unsolved:` need a
   type outside the candidate set or hang the assembler.
3. `metal-perf air <library> --top 200` counts `llvm.agx*` call sites in Apple's code:
   `MetalPerformancePrimitives.framework/.../libTensorOps.rtlib` and the toolchain runtime
   libraries in `usr/metal/<version>/lib/applegpu-nt/*.metallib` (packed bitcode, read directly).
   `--function <regex> --dump ir.ll` shows the constants and operand preparation around a call,
   which is the fastest way to learn flag meanings.

## Learn what the backend does with them

The AGX lowering is in `usr/metal/<version>/lib/libapplegpu-nt.dylib`; its LLVM is not reachable
with `-mllvm` or `-mtranslator`. Analyze it statically:

1. `lipo -thin arm64 libapplegpu-nt.dylib -o lib.arm64.dylib`, then open it in IDA through REA
   (`open_binary` with `provider_id: "ida"`; first analysis takes a few minutes).
2. Find string offsets with `grep -aboF '<text>' lib.arm64.dylib` (the image base is 0, so file
   offsets in `__cstring` equal addresses) and pass them to `xrefs`. REA `search_strings` over this
   library exceeds the response budget; prefer exact addresses.
3. Decompile the referencing functions with `procedure_pseudo_code`. Good starting strings: the
   intrinsic name, `gemm_cop`, `MXU`, `CacheCtl`, and the `AGC_*` environment switch names.
4. If the IDA worker stops responding, `open_binary` again; the database is cached.

## Before relying on one

- Compare a kernel that uses it with a CPU reference whose outputs are large enough that a wrong
  result fails the tolerance: zeroing the kernel output must fail the test.
- Guard `agx3` calls with `__metal_supports_family(1009)` and keep a public fallback; select MXU
  kernels on the host.
- Measure with `metal-perf ab run`. A plausible mechanism (bypassing L2 for streamed weights) is
  not a speedup until interleaved runs show one.
