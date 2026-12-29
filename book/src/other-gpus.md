# Counters on NVIDIA GPUs and Android phones

Find out which hardware counters, sensors, and Neural Accelerator readings a GeForce RTX 4090, a Snapdragon phone, and a Pixel offer, and read them while a kernel runs.

## Overview

Outside macOS, `metal-perf` lists counters with `counters list`, reads them with `counters run` and `counters kernel`, reads sensors with `telemetry status`, and shows what the driver made of a kernel with `shader`. The lists are part of the program. The readings come from interfaces that need no root access:

| Device | Counters | Sensors |
| --- | --- | --- |
| NVIDIA GPU, checked on an RTX 4090 with driver 621.47 on Windows 11 | CUPTI, from the CUDA toolkit | NVML and NVAPI, from the driver |
| Adreno 8xx phone, checked on an Adreno 850 with Android 17 | The kernel driver, or Perfetto | Perfetto and the thermal service |
| PowerVR DXT phone, checked on a Pixel 10 Pro XL | Perfetto | Perfetto and the thermal service |

`counters run` covers everything the GPU does, not just your command. Close other programs that draw or compute.

## Set up CUPTI

NVIDIA's counters come from CUPTI, a part of the [CUDA toolkit](https://developer.nvidia.com/cuda-downloads). Install the toolkit and open a new terminal, so that `CUDA_PATH` is set. `metal-perf` then finds CUPTI below `CUDA_PATH`. If yours is somewhere else, pass its folder with `--cupti`.

By default, only administrators can read performance counters on Windows. To allow every account, open the NVIDIA Control Panel, choose Desktop > Enable Developer Settings, then Developer > Manage GPU Performance Counters, and allow access for all users. Without that permission, the command stops with `CUPTI_ERROR_INSUFFICIENT_PRIVILEGES`.

In the Windows Subsystem for Linux, install the toolkit for Linux. The Windows setting applies there too. `counters run` and `telemetry status` work, but `counters kernel`, `shader`, and `roofline` need NVIDIA's Vulkan driver, which isn't available there. Run those three on Windows.

## Read counters while a command runs

Pass the counters by name, then the command:

```sh
metal-perf counters run --counter dram__bytes_read.sum --counter dram__bytes_write.sum -- ./my-benchmark
metal-perf counters run --counter SP_BUSY_CYCLES --counter SP_ALU_WORKING_CYCLES -- ./my-benchmark
```

The output gives the mean and the largest sample, the sum, and the number of samples. For a counter of bytes, cycles, or instructions, read the sum. For a percentage or a rate, read the mean and the largest value.

A GPU can count only a few things at once. If the counters you ask for don't fit, `metal-perf` runs your command again for the rest on an NVIDIA GPU. On a phone it says so, and you split them over several runs.

## NVIDIA counters

`counters list` marks where each of the RTX 4090's 3,863 counters is available:

- `Sampled` counters (1,437) are read at a fixed interval, whichever interface your program uses, including Vulkan. Use `counters run`.
- `Profiler` counters (2,172) exist only around a single kernel. Use `counters kernel`, which also reads the `Sampled` ones.
- `Patched` counters (254, all with `__sass_` in their names) need a CUDA kernel, because NVIDIA's tools add instructions to it. `metal-perf` runs Vulkan kernels and can't read them.

A sampled name needs an ending: `.sum` or `.avg`, `.avg.per_second` for a rate, or `.avg.pct_of_peak_sustained_elapsed` for a share of the peak.

| Question | Counter |
| --- | --- |
| How many bytes move between the GPU and DRAM? | `dram__bytes_read.sum`, `dram__bytes_write.sum` |
| How close is DRAM to its limit? | `dram__throughput.avg.pct_of_peak_sustained_elapsed` |
| How busy are the shader cores? | `sm__inst_executed_realtime.avg.pct_of_peak_sustained_elapsed` |
| How busy are the tensor cores? | `sm__pipe_tensor_cycles_active.avg.pct_of_peak_sustained_elapsed` |
| How much does the second-level cache serve? | `lts__t_bytes.sum`, `lts__t_sectors_lookup_hit_realtime.sum` |
| How much crosses PCI Express? | `pcie__read_bytes.sum`, `pcie__write_bytes.sum` |

The largest one-millisecond sample of `dram__bytes_read.sum` during `metal-perf roofline` agrees with the read bandwidth that it measures.

Which operations the tensor cores execute, such as INT8 products, is available only through the `Profiler` counters called `sm__ops_path_tensor_src_*`.

### Count around one kernel

`counters kernel` runs a SPIR-V kernel and counts exactly what it does, without the rest of the system:

```sh
metal-perf counters kernel my-kernel.spv --groups 1024 1 1 --counter dram__bytes_read.sum --counter sm__ops_path_tensor_src_int8.sum
metal-perf counters kernel my-kernel.spv --groups 1024 1 1 --json
```

Without `--counter` it reads all 3,609 counters. The GPU can't count them at once, so the kernel runs 578 times, which takes about 4 seconds for a short one.

Every buffer that the kernel binds is new, 64 MiB large (`--buffer-mib`), and filled with zeros before each pass. Kernels with other bindings, such as images, aren't supported. Pass push constants in order with `--push`: `buffer` for the address of a new buffer, or a value such as `u32:64`. If the kernel's work depends on its input, zeros don't represent it; use `counters run` on your own program instead.

Counts use `.sum`, and averages such as `lts__average_t_sector_hit_rate_realtime` use `.ratio`. A kernel that reads 64 KiB in each of 1,024 groups reads 67.1 MB, and `dram__bytes_read.sum` reports 67.1 MB. Counts of work, such as instructions and operations, repeat exactly. Counts of cache misses and small transfers vary between runs.

> **Note:** CUPTI comes under the license of the CUDA toolkit. NVIDIA's separately downloaded Nsight Perf SDK has a stricter one, which restricts publishing its readings. `metal-perf` doesn't use that SDK.

## See what the driver compiled

`shader` compiles a SPIR-V kernel without running it and prints what the driver reports. The driver must support `VK_KHR_pipeline_executable_properties`:

```sh
metal-perf shader my-kernel.spv
metal-perf shader before.spv after.spv
```

On NVIDIA GPUs you get the registers, the code size, and the memory that the driver added because values didn't fit into registers. With `nvdisasm` from the CUDA toolkit, the command also counts the instructions of every loop by kind. For the FP32 kernel of `roofline`, it finds one loop of 131 instructions, 128 of them `FFMA`. In your own kernels, look for register copies and byte shuffles in the loop that your source doesn't mention.

If you pass several modules, such as two versions of a kernel, they appear side by side.

## Adreno counters

An Adreno 850 offers two kinds, marked in `counters list`:

- `Raw` counters (2,850) come from the kernel driver. They are the GPU's own counts, with the names that the open source Mesa driver uses. Qualcomm publishes no descriptions. `BV_` names belong to the pipe that sorts geometry, so ignore them for compute.
- `Driver` counters (82) come from Qualcomm's driver through Perfetto, ready to read as percentages and rates.

One run reads one kind. Reading raw counters turns on a switch of the kernel driver and puts it back afterward; an `adb` shell is allowed to do that.

| Question | Counter |
| --- | --- |
| How busy are the shader processors, and their arithmetic? | `SP_BUSY_CYCLES`, `SP_ALU_WORKING_CYCLES` |
| How many bytes come from memory? | `GBIF_AXI0_READ_DATA_BEATS_TOTAL` plus `GBIF_AXI1_READ_DATA_BEATS_TOTAL`, times 64 |
| How many of them did the second-level cache ask for? | `UCHE_VBIF_READ_BEATS_CH0` plus `UCHE_VBIF_READ_BEATS_CH1`, times 32 |
| The same as rates | `% Shaders Busy`, `Read Total (Bytes/sec)`, `Clocks / Second` |

The beat sizes are measured: over one roofline run, both products and the driver's own byte counter agree within 1%. The `SP_` counters add up all shader processors, so they grow faster than the clock.

A raw sample can cover more than the interval you asked for, because the phone sometimes delays the program that reads it. Use the sum, and don't turn the largest sample into a rate.

## PowerVR counters

The Pixel 10 Pro XL has 62 `Driver` counters, among them `GPU Utilization`, `Compute Shader Load`, `USC Utilization`, `GPU Memory Interface Load`, and `GPU Clock Speed`. `Compute Active` stays at zero even while a kernel runs, so use `Compute Shader Load`.

Reading them starts the system's own counter service. On the Pixel the shell isn't allowed to stop it, so it stays idle in the background until the phone restarts.

## NVIDIA sensors

NVML reports clocks, utilization, power, energy, temperature, fan, memory, and PCI Express traffic. NVAPI adds the hot spot and memory junction temperatures and the core voltage. NVIDIA doesn't document those three calls, and a driver update can remove them; `telemetry status` then leaves them out.

`slowdown` lines explain a low clock. Under the roofline's load, the RTX 4090 reached its 450 W limit and dropped from 2,715 to 2,505 MHz.

## Phone sensors

On Android, `telemetry status` reports temperatures and, where the phone has meters, the power of each rail. The Pixel measures 32 rails, among them the GPU, the memory, and the Edge TPU. The REDMAGIC 12 Pro lists rails for the GPU and the Neural Accelerator, but their meters stand still at zero, so they are left out.

Keep the screen on while you measure. With the screen off, the same REDMAGIC reached between 29% and 77% of its peak arithmetic rate. `telemetry status` and `roofline` warn about it.

## Neural Accelerators

| Chip | What you can read |
| --- | --- |
| Tensor cores of the RTX 4090 | Their rate for each number format with `roofline`, their busy time and instructions with `counters run`, and their operations for each number format with `counters kernel` |
| Hexagon of the Snapdragon | Version, vector units, and fast memory with `telemetry status` (V85, 8, and 12.6 MB on the REDMAGIC), and its temperatures, called `nsp`. Its speed with `accelerator` |
| Edge TPU of the Pixel | The power of its two rails with `telemetry status`. Its speed with `accelerator` |

The phones' Neural Accelerators are separate processors, so GPU counters don't show them. Both phones keep their hardware counters closed to programs without root access.

### Measure the Hexagon or the Edge TPU

On a phone with a Snapdragon or a Google Tensor chip, run `accelerator` from `adb shell`:

```sh
metal-perf accelerator
```

It takes a few seconds and prints three kinds of numbers:

- `call` is what one blocking call costs beyond its products. Moving work off the GPU has to save more than that.
- `memory` is how fast the accelerator reads 8-bit weights when it uses each weight once.
- `products` is how many multiply-adds it does each second with constant weights, for five pairs of weight and activation formats on the Hexagon and three on the TPU.

The command times a short and a long stack of matrix products, and the difference gives the rate. The products cancel each other out, so the last one has to return the input. If it doesn't, the command reports an error instead of a rate.

On the Hexagon, each product multiplies 1,024 rows by a 1,024 × 1,024 matrix. With fewer rows, reading the weights sets the limit: on the REDMAGIC, INT8 products reached a third of their rate with 256 rows, and didn't get faster with 2,048 or 4,096.

On the TPU, each product is a 3 × 3 convolution with 128 channels over 32 × 32 pixels, at the clocks of the `burst` performance mode. Use convolutions there: the same INT8 arithmetic as a fully connected layer ran at about a fifteenth of the rate on a Pixel 10 Pro XL. INT16 and FP32 activations run at half the INT8 rate. `memory` varies between runs by up to a half, so repeat the command before you rely on it.

> **Important:** Large fully connected layers can restart the phone. With 512 rows of 1,024 channels, the system's compiler used all 16 GB of a Pixel 10 Pro XL.

The command calls `libQnnHtp.so` from Qualcomm or `libedgetpu_litert.so` from Google, which come with the phone. `metal-perf` contains no code from either. [LiteRT](https://github.com/google-ai-edge/LiteRT) declares Google's functions. An update of the phone can change these interfaces.

## See also

- [Profiling compute kernels](profiling.md)
- [Controlling run conditions](telemetry.md)
