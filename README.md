# metal-perf

See how fast your GPU kernel runs, how fast it could run, and what holds it back.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/computer-graphics-tools/metal-perf/main/assets/roofline-dark.svg">
  <img alt="metal-perf roofline draws the limit of an Apple M5 Max and a kernel that reaches 65% of it" src="https://raw.githubusercontent.com/computer-graphics-tools/metal-perf/main/assets/roofline-light.svg">
</picture>

```sh
cargo install metal-perf --locked
```

## Ask one question at a time

| Question | Command |
| --- | --- |
| How fast can this kernel run here? | `metal-perf roofline` |
| Is the GPU cool and idle? | `metal-perf telemetry watch` |
| Does my kernel spill registers? | `metal-perf shader` |
| Where does the time go, and why? | `metal-perf capture`, then `profile`, `shaders` and `counters` |
| Is my change really faster? | `metal-perf ab run` |

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/computer-graphics-tools/metal-perf/main/assets/watch-dark.svg">
  <img alt="metal-perf telemetry watch shows GPU use, memory traffic, CPU use, power and temperature live" src="https://raw.githubusercontent.com/computer-graphics-tools/metal-perf/main/assets/watch-light.svg">
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/computer-graphics-tools/metal-perf/main/assets/ab-dark.svg">
  <img alt="metal-perf ab run shows every run of two versions of a kernel as a dot and tells which one to keep" src="https://raw.githubusercontent.com/computer-graphics-tools/metal-perf/main/assets/ab-light.svg">
</picture>

## Works on

Apple silicon with every command, most of them without Xcode. NVIDIA GPUs and Android phones with `roofline`, `shader`,
`counters` and `telemetry status`. A Mac needs no `sudo`, and `--json` serves scripts and agents.

## Learn more

- [Using metal-perf](book/src/commands.md): every command, its requirements and its exit codes
- [Apple GPU compute reference](book/src/SUMMARY.md): how the hardware works and how to write fast kernels for it
- [Rust library](https://docs.rs/metal-perf) and [agent skill](skills/metal-gpu-perf/SKILL.md)

MIT license
