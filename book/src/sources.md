# Sources and version scope

Find the specifications, headers, and research behind this reference.

## Overview

Use the SDK and manuals installed with the build you're measuring. A current webpage can describe features that an older deployment target doesn't have. Pages that describe implementation details use the [reference configuration](evidence.md#reference-configuration).

The implementation reference uses macOS 27.0 SDK build 26A425, Metal toolchain 27.1.266.1, and compiler 32023.921.6. [GPU counter architecture](counter-architecture.md) was checked on macOS 27.2.1 build `26B131` with Xcode 27.2.

API availability, storage representation, accepted operand type, native arithmetic, and throughput are separate properties. Each needs its own evidence.

## Primary references

| Reference | What it covers |
| --- | --- |
| [Metal Shading Language specification 4.1](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf) | Language, active lanes, memory operations, atomics, and matrix participation |
| [Metal feature tables](https://developer.apple.com/metal/capabilities/) | Family capabilities and API-visible limits |
| [Metal 4 core API](https://developer.apple.com/documentation/metal/understanding-the-metal-4-core-api) | Command allocation, submission, and resource management |
| [Resource synchronization](https://developer.apple.com/documentation/metal/resource-synchronization) | Ordering and visibility scopes |
| [MPP programming guide, version 1](https://developer.apple.com/download/files/Metal-Performance-Primitives-Programming-Guide.pdf) | TensorOps execution and GEMM starting points |
| [M5/A19 machine learning overview](https://developer.apple.com/videos/play/tech-talks/111432/) | GPU Neural Accelerators and matrix-kernel design |
| [M5/A19 graphics and profiling overview](https://developer.apple.com/videos/play/tech-talks/111431/) | Dynamic Caching, occupancy influences, and profiling |
| [M3/A17 Pro GPU overview](https://developer.apple.com/videos/play/tech-talks/111375/) | Core layout, the register file as a cache, and occupancy |
| [Scaling compute workloads](https://developer.apple.com/videos/play/wwdc2022/10159/) | Occupancy guideline, concurrent dispatches, and threadgroups across cores |
| [CUDA programming guide](https://docs.nvidia.com/cuda/cuda-programming-guide/) | NVIDIA's terms for the same ideas |
| [Metal tensor operations](https://developer.apple.com/videos/play/wwdc2026/330/) | Cooperative intermediates, reductions, and supported tensor representations |
| [Metal developer tools](https://developer.apple.com/metal/tools/) | Capture, inspection, and performance-tool roles |
| [GPU investigation with agents](https://developer.apple.com/documentation/xcode/investigating-gpu-issues-with-ai-agents) | Scripted capture and debugger workflow |
| [Shader bottlenecks](https://developer.apple.com/documentation/xcode/reducing-shader-bottlenecks) | Utilization and limiter interpretation |
| [GPU memory bandwidth](https://developer.apple.com/documentation/xcode/measuring-the-gpus-use-of-memory-bandwidth) | Memory-interface counter interpretation |
| [GPU occupancy](https://developer.apple.com/documentation/xcode/finding-your-metal-apps-gpu-occupancy) | Concurrency and resource pressure |
| [Counter buffers](https://developer.apple.com/documentation/metal/gpu-counters-and-counter-sample-buffers) | Counter capability and timestamp conversion |
| [MTL4CounterHeap](https://developer.apple.com/documentation/metal/mtl4counterheap), [timestamp granularity](https://developer.apple.com/documentation/metal/mtl4timestampgranularity) | Timestamp storage and observer effects |

## Installed interfaces

| Interface | Read for |
| --- | --- |
| `MTLDevice.h`, `MTLComputePipeline.h` | Device and compiled-pipeline limits |
| `MTL4CommandQueue.h`, command allocator/buffer headers | Submission and lifetime |
| `MTL4ComputeCommandEncoder.h`, `MTL4Counters.h` | Dispatch barriers and timestamp semantics |
| `MPPTensorOpsMatMul2d.h` and implementation headers | Data types, descriptor modes, cooperative compatibility, and scope constraints |
| `MTLTensor.h` | Tensor representations, usage, and availability |
| Installed `gpucapture`, `gpudebug`, `metalperftrace` manuals and help | Actual supported syntax |

## Open source research

| Repository or paper | What it covers |
| --- | --- |
| [`BaseRT` (`arXiv:2607.19438`) / `basecompute/baseRT`](https://github.com/basecompute/baseRT) | M5 Neural Accelerator / Metal 4 `matmul2d` and TensorOps characterization |
| [Apple Neural Engine study](https://arxiv.org/abs/2606.22283) | Number formats, limits, and performance of the Neural Engine, measured on M1 and M5 |
| [`ml-explore/mlx`](https://github.com/ml-explore/mlx) | Production Metal GEMM and quantized kernels, and Metal 4 Neural Accelerator paths |
| [`ggml-org/llama.cpp`](https://github.com/ggml-org/llama.cpp) | Metal quantized GEMV/GEMM kernels and simdgroup matrix fallbacks |
| [Mesa](https://gitlab.freedesktop.org/mesa/mesa), its Freedreno register database (MIT license) | Names of the Adreno 8xx hardware counters |
| [NVIDIA nvperf-core](https://github.com/NVIDIA/nvperf-core) (Apache License 2.0) | Declarations of the profiler that counts around Vulkan kernels |
| [`dougallj/applegpu`](https://github.com/dougallj/applegpu) & Asahi Linux Mesa `agx` | Apple GPU ISA, register allocation, and uniform/shader execution semantics |
| [`philipturner/metal-benchmarks`](https://github.com/philipturner/metal-benchmarks) | Apple silicon memory bandwidth, ALU/matrix ceilings, and occupancy studies |
| [`tmc/gputrace`](https://github.com/tmc/gputrace) & [`bearcove/gputrace-rs`](https://github.com/bearcove/gputrace-rs) | `.gputrace` capture structure and APS counter extraction tooling |
| [`vladkens/macmon`](https://github.com/vladkens/macmon) & [`zeus-apple-silicon`](https://ml.energy/zeus/) | Sudoless `IOReport` Energy Model, `GPUPH`, and `pmgr` `voltage-states9` DVFS telemetry |
| [`karpathy/autoresearch`](https://github.com/karpathy/autoresearch), `KernelBench`, `AlphaEvolve`, `Kevin-32B` | Autonomous performance loops: LOC simplicity criterion, thought-masking failed trajectories, multi-turn causal refinement, Goodhart mitigation |

