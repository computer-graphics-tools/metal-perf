# Private `llvm.agx*` intrinsics

Use this when public MSL cannot express an operation the hardware has: MXU tile multiplies with
explicit transpose and signedness, loads and stores with a cache policy, masked memory operations,
or packed 4-bit, 8-bit and FP8 conversions. The book chapter `book/src/private-intrinsics.md` holds
the signatures, flag values, lane layout and the linking recipe. These intrinsics are unsupported:
re-run the steps below after every toolchain update.

## Find and type them

1. List candidate names from the intrinsic string table of the versioned `metal-as` (`usr/metal/<version>/bin/air-as`): e.g. `strings ... | grep '^llvm\.agx'`. Families: `llvm.agx.` (sampling), `llvm.agx1.`, `llvm.agx2.`, `llvm.agx3.` (MXU, cache control, masked memory).
2. Use `metal-perf shader <source.metal|.metallib> --arch applegpu_g17s --json` to verify register/spill/NAX-scratch effects of intrinsics in compiled shaders without touching the GPU, and test candidate IR stubs directly with `xcrun metal-as` / `xcrun metal-objdump`.
3. `metal-perf air <library> --top 200` counts `llvm.agx*` call sites in Apple's code:
   `MetalPerformancePrimitives.framework/.../libTensorOps.rtlib` and the toolchain runtime
   libraries in `usr/metal/<version>/lib/applegpu-nt/*.metallib` (packed bitcode, read directly).
   `--function <regex> --dump ir.ll` shows the constants and operand preparation around a call,
   which is the fastest way to learn flag meanings.

## Before relying on one

- Compare a kernel that uses it with a CPU reference whose outputs are large enough that a wrong
  result fails the tolerance: zeroing the kernel output must fail the test.
- Guard `agx3` calls with `__metal_supports_family(1009)` and keep a public fallback; select MXU
  kernels on the host.
- Measure with `metal-perf ab run`. A plausible mechanism (bypassing L2 for streamed weights) is
  not a speedup until interleaved runs show one.
