# GPU metric reference

Look up what each Xcode GPU metric measures, which unit it uses, and which conclusions it doesn't support.

## Overview

A GPU profile mixes time, percentages, rates, and counts. Most wrong conclusions come from reading one kind of number as another, so check the unit and the scope before you act on a value.

Arithmetic units run scalar and vector operations, and GPU Neural Accelerators run supported matrix operations. Registers, private storage, threadgroup storage, and caches can share physical backing under Dynamic Caching, but they remain separate logical categories. The counters you get depend on the device, shader stage, profiling mode, and selected interval.

Read a profile in this order:

1. Scope and GPU time.
2. The expensive shader or source region.
3. Unit limiters and utilization.
4. The memory hierarchy.
5. Occupancy influences.
6. Registers and generated code.
7. A controlled timing before and after your change.

## Identify the unit first

The following table shows which question each kind of number answers:

| Kind of number | Question it answers | What it doesn't tell you |
| --- | --- | --- |
| Time, ns/µs/ms | How long did this event or interval take? | CPU and GPU time aren't interchangeable |
| Source/shader cost, % | How much selected profile cost is attributed here? | The same percentage of removable application time |
| Utilization, % | How busy was this execution unit doing work? | How much faster the whole app would be at 100% |
| Limiter, % | How much pressure did this unit show, including stalls? | An exclusive share of total time |
| Occupancy/residency, % | How much execution or storage capacity was occupied? | A cache-hit rate or useful arithmetic rate |
| Occupancy influence, % | Which pressure influenced the concurrency controller? | A percentage of wall time spent stalled |
| Bandwidth, bytes/s | How fast did data cross this particular interface? | The total traffic across all cache levels |
| Count or bytes | How much work, code, or storage is reported? | Time; check whether the number is static or measured at runtime |

Counters overlap. Don't add ALU, memory, and accelerator percentages to get 100%. Apple documents [utilization and limiters](https://developer.apple.com/documentation/xcode/reducing-shader-bottlenecks) and [bandwidth](https://developer.apple.com/documentation/xcode/measuring-the-gpus-use-of-memory-bandwidth).

### Read the output of metal-perf counters

`metal-perf counters` keeps the captured unit of each counter and reports every group cell as `mean (samples)`. Counters in the same capture can have different sample counts.

- **Missing units** appear as `unavailable`. Don't infer percent, bytes, or time from a label alone.
- **`GiB / Second` and decimal GB/s** are different units.

> **Important:** The APS hardware timeline takes a sample approximately every 20 µs. Kernels shorter than ~40–60 µs (`< 3` samples per dispatch) suffer heavy sampling aliasing. Treat an isolated limiter with `< 3` samples as inconclusive unless `metal-perf counters --dispatches` confirms it (`performance/commands/dispN/counters/compute_kernel`).

![The profiler samples counters about every 20 microseconds. A kernel of 120 microseconds gets six samples. A kernel of 30 microseconds gets one, which is too few to trust.](images/counter-sampling.svg)

See [counter architecture internals](counter-architecture.md) for the path through the driver, `GPURawCounter`, and `GTShaderProfiler`.

## Timing and source attribution

Use these metrics to find where GPU time goes. A profiling replay isn't the same measurement as uninstrumented live decoding.

| Metric | Meaning | Interpretation |
| --- | --- | --- |
| GPU duration/time | GPU time under the selected command, shader, or interval definition | Confirm whether this is elapsed span or summed interval duration; they can differ |
| CPU encode/submit time | Time the CPU spends preparing and sending GPU work | A faster GPU kernel need not reduce this |
| Queue/scheduling delay | Time between work being submitted and starting | May include other GPU work and dependencies |
| Shader cost | Share of the selected profile attributed to a shader | Only compare percentages with the same parent scope |
| Source-line/function weight | Where the profiler attributes execution cost | A slow load can place cost on a later consumer. Don't assume deleting a line saves its full weight. |
| Inclusive function cost | The function plus work in its callees | Don't add this to the costs of its child calls |
| API dispatch count | Compute dispatch commands in the captured command tree | Not the number of shader timeline intervals |
| Invocation count | The producer's reported count for the selected shader or operation | Preserve that view's definition; don't derive it from timeline interval count |
| Timeline interval count | Number of reported begin/end ranges for the selected shader | One API dispatch can have multiple intervals; their split cause may be unknown |
| Merged interval count | Ranges remaining after the CLI's less-than-50-ns proximity merge | A heuristic timeline count, not API dispatches or shader invocations |
| Mean interval duration | Summed merged-interval durations divided by merged interval count | The CLI's `mean interval`, not mean dispatch time |
| API launch geometry | Thread grid and threadgroup sizes in the captured command | Combine with the pipeline's execution width; more launched work isn't necessarily more useful work |
| Reported `SIMD groups` | The value in the shader-statistics view | Aggregation scope is unverified; don't substitute it for API geometry or occupancy |

See Apple's [source profiling explanation](https://developer.apple.com/documentation/xcode/optimizing-gpu-performance#Optimize-shaders-with-per-line-shader-profiling-statistics).

## Arithmetic and execution units

Each unit has a utilization and a limiter. High utilization can be desirable. A high limiter is a lead to investigate, not proof that one unit causes the whole slowdown.

| Metric | Meaning | What a high value suggests |
| --- | --- | --- |
| ALU utilization | Ordinary arithmetic units are working | Arithmetic activity; not necessarily matrix-accelerator activity |
| FP16 / F16 | 16-bit floating-point arithmetic | Work in that arithmetic category |
| FP32 / F32 | 32-bit floating-point arithmetic | Work such as scaling, conversion results, and accumulations |
| Integer / conditional | Integer and conditional-processing category | Address calculations, integer data processing, or control work; grouping depends on hardware |
| Integer complex | The GPU's complex-integer category | More involved integer operations; inspect generated code to identify which ones |
| Neural Accelerator utilization | GPU matrix hardware is doing work | Matrix activity, not use of the separate Apple Neural Engine |
| Neural Accelerator limiter | Pressure on the matrix execution path, including stalls | Matrix throughput/dependencies may constrain progress |
| Instruction throughput utilization | Activity in processing the instruction stream | The kernel may execute much work beyond its matrix arithmetic |
| Instruction throughput limiter | Pressure on instruction processing, including stalls | Simplifying instructions or dependencies may matter; it isn't a removable-time percentage |
| Compute shader launch limiter | GPU-side pressure from launching compute threads, including launch stalls | A GPU counter; don't read it as CPU command-submission cost |

## Memory and caches

Read the traffic of each category, its residency, and the controller influences together. Don't rank counters by their numerical size.

| Metric | Meaning | Common misreading |
| --- | --- | --- |
| GPU/device read or write bandwidth | Bytes per second across the reported GPU memory interface | Not the sum of every shader load/store or L1 access |
| Read/write bytes | Total data crossing that interface in the selected measurement | Bytes aren't a duration |
| Buffer read/write utilization or limiter | Activity/pressure in the buffer-access path | Not automatically physical DRAM bandwidth |
| L1 read/write bandwidth | Traffic through nearby on-chip cache storage | A large number alone doesn't prove it is saturated |
| Stack/private L1 bandwidth | L1 traffic for shader-private temporary storage | Not all of it is a trip to system memory |
| Stack share of L1 reads/writes | Fraction of reported L1 accesses belonging to stack/private data | 21% of accesses doesn't mean 21% of execution time |
| L1 residency | L1 storage occupied by the reported category | Not the fraction of requests that hit L1 |
| L1 cache-pressure influence | L1 working-set pressure influenced the occupancy controller | Not elapsed time spent waiting for L1 |
| Last-level cache/LLC utilization or limiter | Activity/pressure at the last reported cache level | A separate place in the hierarchy from L1 |
| LLC bandwidth/read bytes | Traffic crossing that cache interface | It need not equal DRAM traffic |
| Cache miss rate | Fraction of requests that were not found at that cache level | A miss isn't necessarily a DRAM access; the next level can satisfy it |
| MMU utilization or limiter | Activity/pressure translating GPU addresses | The GPU is finding memory, not doing matrix arithmetic |
| TLB miss rate | Address translations absent from the translation cache | Not a data-cache miss rate, and not a time percentage |
| Threadgroup/tile memory read/write | Accesses to shader-group shared working storage | Different from per-thread registers, despite shared physical backing on modern GPUs |

Apple's [M5 profiling talk](https://developer.apple.com/videos/play/tech-talks/111431/) describes how registers and private memory on M5 are backed by L1.

## Occupancy and its controller

Aim for lower runtime, not maximum occupancy. Lower concurrency can improve performance when it keeps working data on chip, and more resident threads can help hide latency.

| Metric | Meaning | Interpretation |
| --- | --- | --- |
| Compute occupancy | Fraction of the GPU's thread capacity occupied by compute threads | Resident threads may still wait; occupancy isn't useful arithmetic utilization |
| Vertex/fragment occupancy | The corresponding capacity used by graphics shader stages | Usually irrelevant to compute-only work, but other GPU users can matter |
| Maximum/theoretical occupancy | Potential concurrency allowed by the reported resources/model | Not a guarantee that execution will achieve it |
| Occupancy Manager target | The controller's current ceiling on concurrency | 100% means it isn't imposing a lower ceiling; it doesn't mean actual occupancy is 100% |
| Register-pressure influence | Register-storage pressure contributed to lowering concurrency | Investigate how many values remain live and for how long |
| L1-pressure influence | Cache working-set pressure contributed to lowering concurrency | Investigate the memory categories using L1 |
| Memory-request-stall influence | Backed-up requests in the memory hierarchy influenced the controller | 100% doesn't mean the kernel spent 100% of its time stalled |
| Texture-decompression-stall influence | Texture decompression could not keep up with requests | Relevant to textured workloads; usually not ordinary matmul buffers |

See [Apple's occupancy guide](https://developer.apple.com/documentation/xcode/finding-your-metal-apps-gpu-occupancy).

## Registers, code, and compiler statistics

These values describe the compiled shader. Except where the table says otherwise, they aren't runtime measurements.

| Metric | Meaning | Interpretation |
| --- | --- | --- |
| Live registers at a source line | Working values that must survive at that point | A large peak or long live range can create resource pressure |
| Allocated/temporary registers | Register resources reported for the compiled shader | Not the same as the number live at every point. Check count units for that view. |
| Uniform registers | Storage for values shared across lanes | Don't add blindly to per-thread register counts |
| Spilled bytes | Compiler-reported spill/private-storage size | It is a size statistic, not a count of spilled values, measured memory traffic, or total stall time |
| Thread-invariant spilled bytes | A separately reported compiler storage category for thread-invariant work | Keep it distinct from ordinary spilled bytes; its physical traffic and allocation scope need separate evidence |
| Constant-calculation registers / phase present | Compiler metadata for the constant-calculation phase | Don't add its register count to per-thread registers or infer runtime cost from its presence |
| Stack load/store instructions | Instructions accessing private temporary storage | They support a spill/private-storage diagnosis; actual execution count matters |
| Static threadgroup memory | Bytes reported by [`pipeline.staticThreadgroupMemoryLength`](https://developer.apple.com/documentation/metal/mtlcomputepipelinestate/staticthreadgroupmemorylength) | Add dynamic threadgroup allocation when checking the device limit |
| Reported `Threadgroup memory (bytes)` | The field in the shader-statistics view | Allocation/aggregation scope is unverified; zero doesn't override the pipeline query |
| Instructions | Compiled instruction count in the statistics view | Loops can execute one instruction many times |
| ALU/FP16/FP32/INT16/INT32/branch instruction counts | Compiled code split by instruction category | Different from runtime utilization counters with similar names |
| Device/threadgroup/texture load/store counts | Compiled memory-operation counts | Not transferred bytes; vector width, repetition, and caching matter |
| Atomic-operation count | Indivisible read/modify/write operations | Contention matters more than count alone |
| Wait | A backend-reported instruction/statistics category | Its precise definition isn't verified; don't interpret 0 as zero GPU waiting |

Keep the following sources and categories apart:

- **`gpudebug` and Xcode can disagree.** The compiler statistics of `gpudebug` and Xcode's shader table can show different spilled bytes, and report registers differently, for the same shader. Neither is a runtime spill measurement.
- **Compiler categories don't add up.** Ordinary spills, thread-invariant storage, and constant-program registers are separate. Don't add their sizes as if they described one register allocation per thread.
- **Private-storage budgets are coarse.** Budgeting can round requirements into coarse counters, so a smaller reported requirement can leave downstream counters unchanged. Budget counters and descriptor fields don't measure physical allocation, residency, or traffic.
- **Threadgroup storage has several numbers.** Static storage, dynamic encoder allocation, compiled accesses, and runtime traffic are different quantities. Check the pipeline query and the actual dynamic allocation separately from the compiler's statistics field.

## Graphics-only counters

These aren't matmul costs unless the selected workload uses those paths.

| Metric | Meaning |
| --- | --- |
| Vertices/primitives/fragments | Geometry or pixel-shading work processed |
| Texture sampling/filtering | Reading texture values and combining nearby samples |
| Texture read-cache pressure | Texture requests stressing their cache path |
| Texture compression ratio | Uncompressed bytes relative to transferred compressed bytes; above 1 saves traffic, below 1 can expose overfetch |
| Compressed texture write inefficiency | How often writes fail to cover whole compression blocks, requiring extra read/modify/write work |
| Depth/stencil tests and overdraw | Visibility work; repeated shading of the same pixels can waste work |

## Avoid common misreadings

- **A Neural Accelerator utilization of, say, 30%** means the matrix hardware is active but not continuously busy during the selected replay. It doesn't promise a free 3.3× speedup.
- **A high instruction-throughput limiter** is an important lead. It isn't the share of time that you could remove.
- **A stack share of L1 reads of about one fifth** means one fifth of the reported L1 read accesses belong to that category. It doesn't mean one fifth of the time is lost to spills.
- **A low occupancy target** means the controller capped concurrency in that replay. Check its influence counters before you blame the register count.
- **A 100% memory-stall influence** means that signal strongly influenced the occupancy decision. It doesn't mean the kernel stalled for 100% of wall time.
- **A high source-line weight** marks a hot area worth examining. A change there must still improve the timing of the complete kernel under realistic cache conditions.

## See also

- [Profiling compute kernels](profiling.md): how to capture and read a trace.
- [GPU counter architecture](counter-architecture.md): where counter values come from.
- [Comparing kernel performance](autotuning.md): how to confirm that a change is faster.
