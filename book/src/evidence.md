# Compatibility and implementation scope

Learn which software and hardware this reference describes, and how certain each kind of statement is.

## Overview

This reference adds implementation details to the public Metal programming model. Where the two disagree, follow the public API. Compiler and driver observations come second.

When you change the compiler, SDK, OS, GPU family, numerical mode, or pipeline specialization, check the implementation details again before you rely on them.

## Reference configuration

Pages that describe implementation details use the following configuration unless they name another.

| Component | Reference configuration |
| --- | --- |
| GPU | Apple M5 Max, 40 GPU cores |
| Unified memory | 128 GiB |
| Operating system | macOS 27.0.1, build 26A434 |
| Metal toolchain | 27.1.266.1 |
| Compiler implementation | Apple LLVM 32023.921.6 |
| Native profiles | `g17s` and `g17d`; numerical behavior applies to M5 Max |

These values identify the machine that was tested. They aren't requirements, and other M5-family devices might have different capacities.

## Understand the terms

| Term | Meaning |
| --- | --- |
| Language requirement | Behavior that the applicable MSL version specifies |
| API requirement | Availability, lifetime, synchronization, or resource behavior that Metal specifies |
| Implementation behavior | A property of the compiler, runtime, or driver, limited to the stated build and forms |
| Numerical limitation | A restriction on inputs, precision, participation, or accumulation |
| Unspecified property | Something this reference doesn't fully describe |
| Hypothesis | A proposed explanation that isn't confirmed yet; always labeled where it appears |

Don't read more into a fact than it says. An exact encoding doesn't tell you latency. A correct numerical result doesn't tell you performance. A compiler statistic counts what the compiler reports, in the compiler's unit. It isn't automatically a physical allocation or a runtime counter.

## Know where each mechanism stops

| Mechanism | What to remember |
| --- | --- |
| Native opcodes and register names | Compiler identifiers can change between versions; register views don't define physical capacity |
| Matrix lowering | Operand type, execution scope, precision, and destination representation affect which instruction the compiler selects |
| Private copy interfaces | Argument types and edge behavior depend on the build; public participation rules still apply |
| Driver records and pool layouts | Internal details, not interfaces for apps; see [Understanding command and private memory](command-memory.md) |
| Resource statistics | Ordinary spills, invariant storage, threadgroup allocation, and runtime traffic are separate quantities |
| Completion events | Retirement, successful execution, and destruction of the backing memory are separate conditions |
| Profiler intervals | A timeline interval isn't always one API dispatch |
| Performance measurements | They apply to one device, software version, power state, workload, and instrumentation |

## Write portable code

Query device capabilities and the limits of each compiled pipeline. Use language and API features only where they're declared available. Don't make your app depend on private interfaces or numeric encoding identifiers, because they aren't portable.

## See also

- [Sources and version scope](sources.md): the documents that define the language and API.
- [M5 hardware](m5-hardware.md): the limits of the reference device.
