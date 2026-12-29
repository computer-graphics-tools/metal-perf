# Summary

[Apple GPU compute reference](introduction.md)

# Tools

- [Using metal-perf](commands.md)

# Execution

- [M5 hardware](m5-hardware.md)
- [Threads, SIMD groups, and memory](gpu-execution.md)
- [Submission and scheduling](scheduler.md)

# Kernel design

- [Multiplying matrices efficiently](matmul.md)
- [Compiling and specializing kernels](compiler.md)
- [G17 instruction reference](instruction-set.md)
- [Calling private AGX intrinsics](private-intrinsics.md)
- [Staging tiles in threadgroup memory](async-copy.md)

# Driver and firmware

- [Understanding command and private memory](command-memory.md)
- [Understanding the firmware interface](firmware-interface.md)
- [Understanding faults and recovery](faults-recovery.md)
- [Understanding memory translation](memory-translation.md)

# Measurement

- [Profiling compute kernels](profiling.md)
- [GPU metric reference](gpu-metrics.md)
- [GPU counter architecture](counter-architecture.md)
- [Counters on NVIDIA GPUs and Android phones](other-gpus.md)
- [Controlling run conditions](telemetry.md)
- [Comparing kernel performance](autotuning.md)

# Reference

- [Compatibility and implementation scope](evidence.md)
- [Sources and version scope](sources.md)
