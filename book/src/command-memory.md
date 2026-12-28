# Understanding command and private memory

Learn how the driver stores your commands, and how it provides the private memory that spills and thread-local arrays use.

## Overview

A compute dispatch uses two kinds of driver memory. *Command storage* holds the encoded commands. *Private memory* backs each thread's stack: dynamically indexed thread-local arrays and register spills.

Private memory is the part you can control. Its size grows with the memory each thread needs, and the driver shrinks it when your process stops submitting work. Keep per-thread storage small, and measure the first command buffer after an idle period separately.

The details on this page describe the G17X driver in build 26A434. Record layouts, profile indices, and pool structures are implementation observations, not an application ABI. For the public lifecycle rules, see [submission and scheduling](scheduler.md).

## Keep private memory small

- **Use little private storage per thread.** Pool size scales with private memory per thread times resident threads. A 16 KiB array per thread produced a 2 GiB pool.
- **Measure the first command buffer after idle separately.** This matters for latency-sensitive work that uses large private memory. Steady-state timing hides the cost.
- **Avoid gaps longer than about 1 s.** Between submissions from the same process, a longer gap lets the pool shrink. The next command then pays for regrowth on the host.

To measure the pool, use the process footprint (`footprint -p <pid>`: *IOAccelerator* and *Reclaimable*) and the GPU's `In use system memory` statistic.

> **Important:** Don't use the IOReport channel *GPU Stats / UMA Pool Memory Usage / Total Number of UMA Pages* as the pool size. It counts 4 KiB units. In build 26A434 it adds each growth twice and subtracts each release once, so it drifts upward.

## Private-memory pool lifecycle

The driver grows and shrinks one pool per process. The pool comes on top of your app's own allocations, and it counts toward the process's memory footprint.

The following table shows each stage. *Implementation* marks behavior defined by the driver, and *observed* marks behavior seen in a running process.

| Stage | Behavior | Basis |
| --- | --- | --- |
| Creation | Each process that runs compute work owns a pool. A kernel without private storage still receives 112 MiB | Observed |
| Sizing | For each command, the driver computes a minimum and a desired size from the pipeline's private-memory requirement. It caps the desired size at the pool maximum and rounds both to the block size | Implementation; block size observed as 8 MiB |
| Growth | When the desired size exceeds the current pool, the host grows the pool synchronously while preparing the command. After three consecutive allocation failures, it uses the minimum size instead | Implementation |
| Publication | The driver publishes new blocks to the GPU through the private-memory descriptor's incremental update before it submits the command | Implementation |
| Idle shrink | A 1 s driver timer keeps a usage estimate per pool, `estimate = max(peak, (peak + 4 × estimate) / 5)`, and shrinks the pool to it in whole blocks. Without submissions the pool shrinks by 20% per second | Implementation and observed |
| Release | After 10 s without use, the pool releases all blocks and purges its backing | Implementation and observed |
| Accounting | Pool memory appears in the process footprint while in use. Retained idle blocks are reported as reclaimable | Observed |

The following figure shows the shrink rate for a pool that receives no new work:

![Without new work, the private-memory pool shrinks by about 20 percent each second. After 10 seconds without use, the driver releases all of it.](images/pool-shrink.svg)

### Cost of an idle gap

The following table shows the extra host time for the first command buffer after a gap, measured on M5 Max with build 26A434. The kernel uses a dynamically indexed 16 KiB thread-local array and runs 1,048,576 threads. The desired size was 2,110,619,648 bytes, and the pool grew to 2 GiB.

| Idle time before the next command buffer | Extra host time before GPU execution |
| --- | ---: |
| 1.0 s or less | about 1 ms |
| 1.25 s | 15–28 ms |
| 1.5–3 s | 26–34 ms |
| 6 s | about 45 ms |
| 12 s (pool released) | about 55 ms |

![Extra host time before a command buffer runs, by idle gap: about 1 ms up to 1 second, 15 to 28 ms at 1.25 seconds, 26 to 34 ms from 1.5 to 3 seconds, about 45 ms at 6 seconds, and about 55 ms at 12 seconds.](images/idle-cost.svg)

A second process kept the GPU busy throughout, so GPU power-state transitions don't contribute to the difference.

Regrowing a fully released pool cost about 27 ms per GiB. When no second process kept the GPU active, a kernel without private storage also added 6–9 ms after gaps of 1.5 s or more. For small pools, that fixed cost dominates. Steady-state benchmarks include neither cost.

## Command storage and private memory are separate

The driver checks the dispatch dimensions, prepares resources and spill state, reserves command storage, and encodes enqueue records. Selected command records are 64 bytes, with further ring and address-space bookkeeping below them.

How these records map to hardware launch, retirement, and all firmware synchronization isn't fully known. No constant in the host code tells you the number of resident SIMD groups or the hardware's scheduling policy.

The following table shows each layer and what you can't conclude from it.

| Layer | Behavior | Limit |
| --- | --- | --- |
| Command storage | Pooled shared-memory objects hold command bytes. Growth copies the used prefix into a larger object | Command-storage size isn't private-memory size |
| Kernel validation | A bounded 616-byte compute payload carries a 72-byte private-memory descriptor, separate from another spill descriptor | Internal layouts aren't an application ABI |
| Private-memory preparation | Command preparation passes the descriptor to a pool, which reuses blocks or allocates more internal resources | A requirement in the descriptor doesn't mean a new allocation for each dispatch |
| Growth control | The G17X factory selects an implicit growth engine that reports support for initial hardware growth | This doesn't tell you when hardware growth happens, or that a dispatch grows the pool |
| Pool generations | A replacement freelist can keep references to backing resources from the previous generation | Replacing a freelist doesn't replace or free its backing |
| Idle shrink | Reduces the retained blocks and can request purge state 4 on the backing memory object; see [pool lifecycle](#private-memory-pool-lifecycle) | While that object is resident, the driver records the request and returns success without invoking the underlying descriptor operation |
| Scheduler retirement | The compute queue tests the descriptor event, invokes completion, releases its reference, clears the ring entry, and advances the head | Device overrides and software stamp forcing exist, so retirement alone doesn't prove successful GPU execution |
| Completion | Pool completion releases reservation bookkeeping and a freelist reference. Block destruction separately releases its internal resource | Completion doesn't destroy the backing immediately |

These layouts don't specify allocation growth, live pool size, physical placement, cache behavior, or private-memory traffic. For the difference between a reported spill requirement and measured traffic, see [compiler statistics](gpu-metrics.md#registers-code-and-compiler-statistics).

## Pool block sizes

The following table shows the normal block sizes without overrides. Internal profile indices identify the implementation. They aren't Metal feature-family values.

| Internal profile | Block size | Nominal pool maximum |
| --- | ---: | ---: |
| 24 | 4 MiB | 4 GiB |
| 25 | 8 MiB | 8 GiB |
| 26 | 16 MiB | 16 GiB |

The effective maximum is capped at 4,192,256 units of 4 KiB and rounded down to a block boundary. The per-page address table reserves eight bytes per 4 KiB unit, rounded to the system page size. These accounting units don't tell you the physical page size.

A separate small-block path returns 128 KiB. Configuration overrides can change the selected sizes.

## Private-memory descriptors

Each pool-ID slot in the selected private-memory descriptor table occupies 64 bytes. Its address fields come from GPU virtual mappings and are encoded with right shifts of seven and six bits. These encodings don't tell you the translation page size.

The following table shows the two backing-address tables, which have separate allocations and roles.

| Table | Stored representation | Published base in shared pool state |
| --- | --- | --- |
| Per-page address table | Full GPU virtual addresses at 4 KiB strides on the populated path | Byte offset 20 |
| Block address table | Eight-byte entries. Host address updates replace bits 12–47 and preserve the remaining bits | Byte offsets 48 and 80 |

Growth appends block-address entries before it increases the published valid-entry count. Publishing an address and preparing its backing are separate operations, so a reserved GPU address doesn't mean that physical memory is resident.

The following table shows the operations on a descriptor.

| Descriptor operation | Scope | Ordering |
| --- | --- | --- |
| Initialization | Writes all eight 64-bit words from the shared pool state | Separate from the later status readback |
| Status readback | Copies selected flags and counters into the shared state. It doesn't reconstruct every initialization field | A returned counter isn't a physical-page inventory |
| Incremental update | Publishes an increased block-address entry count and a shared-state flag in the word at byte offset 40 | `DMB ISH` before and after the write |
| Firmware ID reset | Sets bit 61 and clears selected 28-bit counters, and keeps the address fields | Issues an ID-specific command, polls its busy bit, and brackets descriptor writes with `DSB SY` |

Startup data carries separate GPU and firmware mappings of the descriptor table. The selected GFX1 initialization path writes the GPU address masked by `0x7ffffffffc0` to register offset `0x14000` within its mapped GPU register window. This sets a table reference. It doesn't specify physical page placement.

### Pool-ID reset and retirement

The firmware reset path uses its own mapping to modify the same table. Its polling helper can exit for recovery before the busy bit clears. So resetting an entry or clearing its counters doesn't mean that hardware work has completed or that physical backing was released.

Pool-ID retirement also compares a submission counter that the host updates with a processed counter that the firmware updates. Unequal counters, a nonzero per-ID guard, or a pending reset can defer retirement. A later scan retries pending resets.

After the checked ID-command poll succeeds, firmware requests cache cleaning and invalidation over the 136-byte shared state and clears completion-pending bookkeeping. An accepted request can stay deferred, and these operations don't prove that physical pages were released.

## Physical backing

Growing private memory, preparing a descriptor, accepting a purge request, and releasing physical pages are four different operations. A smaller freelist or a successful purge request doesn't mean that physical pages have already been released.

Blocks use pageable buffer descriptors. A new pageable block starts with a VM object that has zero resident pages, kept alive through a memory-entry reference. The reference records the covered range separately from the descriptor's preparation state.

Preparation can wire virtual backing, and it can reuse memory that's already prepared. When wiring is required, the descriptor obtains a page list through its memory-entry reference. GPU mapping commits follow in a separate step. Successful descriptor creation, preparation, or table publication doesn't count newly allocated physical pages.

The following table shows how preparation finds each page.

| Preparation path | Physical-backing behavior |
| --- | --- |
| Suitable resident page | Reuses the page already associated with the object and offset |
| Eligible empty object | Acquires free page records from a CPU list or the VM allocator, inserts them into the object, and records their physical page numbers in the page-list result. Object offsets advance by 16 KiB |
| General unresolved page | Invokes VM fault resolution and uses the returned page according to its result |
| Unavailable free page | Can wait and retry, or fail through the request's cleanup path |

The system tracks physical-frame ownership separately from GPU freelist capacity. The examined allocator acquisition and release paths update the same frame-group bitmap table. The selected path and options control page clearing, so not every acquired page is cleared.

### Rollback after a failed preparation

A failed preparation aborts acquired page lists before it releases their list references. What happens to each page depends on the saved page and list state, as the following table shows.

| Rollback operation | Effect |
| --- | --- |
| Remove a wire reference | Decrements the page's wiring count. Eligible zero-count pages can be requeued |
| Requeue a retained page | Changes queue state without returning the page through the free-page path |
| Return an eligible page | Prepares the page for batched free-page return |

Rollback doesn't free every prepared page. The backing VM object can still own retained pages, because page-list references and VM-object ownership have separate lifetimes.

### Completion and purge

On the examined pageable-descriptor path, completion decrements the wiring count. When the count reaches zero, outstanding direct memory access (DMA) activity causes a panic. Otherwise completion finalizes the page-list state.

On unwire, ordinary backing can replay a deferred purge-state request. Backing marked always-volatile requests states 2 then 3 instead, so an earlier state-4 request isn't necessarily the operation that runs at this point. Read purge results and physical-page counts separately.

### From destruction to free pages

Destruction separately balances remaining preparation references and releases mapping references. A shared memory-reference record is destroyed only when its count drops from one to zero, which releases its stored kernel port send rights. The following table shows the ownership steps that come next.

| Boundary | Reclamation behavior |
| --- | --- |
| Last memory-entry send right | The registered cleanup callback detaches the memory entry and destroys its port. Entries that carry VM-copy backing discard that copy |
| VM-copy disposal | Releases referenced VM objects. Other entry types follow separate cleanup paths |
| VM-object release | Remaining references preserve the object. Final teardown can wait for paging activity or defer work to a reaper |
| Resident-page disposal | Eligible pages are detached from the object and returned through batched allocator updates |

So destroying a descriptor can lead to free physical pages, but not always immediately. Shared references, object state, and paging in progress can keep the backing after the descriptor is gone.

A dedicated reaper thread handles deferred VM-object destruction. It removes objects from the deferred queue, waits for their paging and activity counts to reach zero, and then runs terminal cleanup. This wait and the later page reclamation are separate from GPU command completion.

When both counts reach zero, the end of paging and the end of activity can each wake this waiter. The end of paging also has its own wake event for when the paging count reaches zero. Releasing the page-list object's own reference is a separate operation. Its final disposal can release an additional tracked activity reference.

## See also

- [Submission and scheduling](scheduler.md): the public rules for command memory and residency
- [Understanding the firmware interface](firmware-interface.md): how the firmware reports private-memory thresholds
- [Understanding memory translation](memory-translation.md): how GPU addresses map to memory
- [Controlling run conditions](telemetry.md): how idle time affects your measurements
