# Understanding the firmware interface

Learn how the driver and the GPU firmware exchange commands, events, and completion values.

## Overview

GPU firmware runs on coprocessors, separate from your shaders. The host driver sends it control commands through a ring buffer. The firmware answers through event rings, and reports finished work by writing *stamps*, which are values in shared memory.

You can't call this interface from your app. It's useful when you read a system trace or a GPU error, because it shows which steps are separate. Reading a command, writing a stamp, and releasing a resource are three different events.

This page describes build 26A434. Ring layouts, command numbers, and event types are implementation identifiers, not an application ABI.

![The host driver writes control commands to a ring in shared memory. The GPU firmware reads them, writes events to event rings, and writes completion stamps. The driver reads both.](images/firmware-rings.svg)

> **Important:** To know that your work finished, use Metal's completion and resource-lifetime rules. A control wait can't replace a shader-completion dependency.

## Firmware roles

The G17X host driver separates control commands, firmware events, and shared completion stamps. In the reference configuration, the published firmware UUIDs identify the following variants:

- **GFX, the scheduler role:** `armfw/a000`
- **GFX1, the power role:** `armfw1/a000`

A matching UUID identifies the firmware variant. It doesn't tell you that the live firmware memory is byte-for-byte identical.

### Loading and discovery

The reference GFX and GFX1 providers advertise `pre-loaded` and `no-firmware-service`. RTBuddy tests whether these properties are present when it initializes its loader flags. Firmware-service discovery matches `RTBuddyFirmwareService` and its `Role` property. Separate AGX clients attach through `RTBuddyService` to communicate with GPU endpoints.

The coprocessor provider nubs come from device-tree entries. Preloaded segment metadata is a boot-configuration input to this path. The host allocates command and event rings separately, later.

Firmware startup also imports populated memory-region descriptors through a 54-entry index table. Source and destination records have a 40-byte stride. The import copies bytes 0–35 when the source record's first 64-bit word is nonzero. These region indices are separate from control-command identifiers and event-packet types.

### Deferred work in GFX1

The selected GFX1 implementation tracks deferred work in a separate 64-bit pending mask. The worker atomically takes and clears the mask, applies state-dependent filtering, and dispatches through 36 mask/callback/selector records. Matching callbacks receive their registered selector and a mutable pending mask. Repeated notifications of the same bit can merge into one. This mechanism is separate from the firmware event ring.

## Control and event rings

Control-ring progress, stamp publication, and resource retirement are separate steps. The following table shows what each one means.

| Boundary | Behavior | What it tells you |
| --- | --- | --- |
| Control publication | Copies a 64-byte entry into a 256-slot ring. Executes `DMB ISH` before publishing the write cursor | A control entry is available to firmware |
| Control consumption | Executes a command handler, then advances the read cursor modulo 256 | The entry was consumed. Invalid or ignored commands can also advance the cursor |
| Threshold response, command 33 | Accepts an ID below 256 and writes it to a register block | Not that memory growth succeeded or that hardware acknowledged it |
| ID retirement, command 46 | Checks the supplied identity against a per-ID state record, removes selected dependency state, and may resume blocked work | State was retired, not that physical backing was released |
| Event publication | Publishes 72-byte entries. The selected firmware producer executes `DSB SY` before and after write-cursor publication | Event data and its notification are ordered |
| Stamp notification, event 1 | Carries four 32-bit stamp-index bitmaps. The host wakes the selected waiters | Waiters can check their stamps. The notification doesn't write the stamp values |
| Private-memory events | Firmware produces the threshold notification, but not asynchronous allocation or grow completion (see [event types](#event-types)) | Private-memory growth is signaled through the threshold path, not through an asynchronous grow request |

The selected control-consumption tail has no explicit barrier. The event producer does, but don't assume that every firmware ring has the same barriers.

## Event types

Each 72-byte event entry starts with a 32-bit type. The host validates the type and dispatches the entry to a handler. The following table lists the driver's type identifiers (`kAGFIFirmwareEventType…`) and shows which types the packaged G17X firmware images in build 26A434 produce.

| Type | Identifier | Host handling | Produced by |
| ---: | --- | --- | --- |
| 0 | `FirmwareAlive` | Device-specific alive handler | None |
| 1 | `StampsUpdated` | Wakes waiters for the stamp indices in the bitmaps | GFX, GFX1 |
| 2, 3, 5, 11 | — | Skipped; no handler | None |
| 4 | `GPURestart` | [Recovery](faults-recovery.md#recovery-protocol) | GFX |
| 6 | `AllocatePMMemory` | Queued to an 8-entry host ring. A deferred worker serves the parameter-buffer manager. While the ring is full, the host retries every 100 ms | GFX |
| 7 | `ChannelError` | [Channel-error report](faults-recovery.md#channel-errors) | GFX, GFX1 |
| 8 | `MtrResult` | Forwarded to a metrology client | None |
| 9 | `UMAAsyncAlloc` | Queued to a 64-entry host ring whose deferred action is empty | None |
| 10 | `SharedEventSignalComplete` | Signals the shared event identifier | GFX |
| 12 | `ProcessExitComplete` | Removes the exited process object | GFX, GFX1 |
| 13 | `UMAAsyncGrowRequestComplete` | Private-memory free-list callback | None |
| 14 | `RTCompletionEvent` | Performance-controller notification | None |
| 15 | `UMAThresholdInterrupt` | Publishes the private-memory free list's block count, then sends threshold response command 33 | GFX |

"None" means that no packaged GFX or GFX1 image (variants `a000`, `a010`, `a020`) writes the type to its event ring. Each GFX image has exactly three barrier-bracketed write-cursor publications, and each GFX1 image has two. Every packet type that reaches them is a constant, which rules out the other types for the shipped firmware. It doesn't cover firmware from other OS builds, or ring writes that don't come from firmware code.

### The private-memory threshold event

The threshold handler compares the free list's block count with the count already published in its private-memory descriptor. When the free list holds more blocks, the handler publishes the larger count through the descriptor's incremental update. Then it sends command 33 with the pool identifier.

The event doesn't allocate memory. The host appends blocks to the free list before it publishes them.

## Event ring layout

The examined event ring uses a 48-byte control region and an 18,432-byte data region with 256 entries of 72 bytes, packed into shared backing. Its read cursor is at control offset 0, and its write cursor is at offset 32. The producer advances modulo 256 and waits when the next write cursor equals the read cursor. At most 255 entries are outstanding.

The primary and secondary firmware event channels occupy separate parts of one shared allocation. The following table shows their byte offsets from the allocation base in the selected layout.

| Channel | Control offset | Data offset | Control bytes | Data bytes |
| --- | ---: | ---: | ---: | ---: |
| Primary | 62,016 | 62,656 | 48 | 18,432 |
| Secondary | 800,000 | 800,640 | 48 | 18,432 |

Each region uses the same offset in its CPU and firmware mappings, with 64-byte alignment. Separate channel addresses don't imply separate backing resources, physical contiguity, or identical access permissions.

Startup publishes separate control and data addresses into the firmware's shared structure. Other adjacent ring addresses serve separate channels. Records of the same size there aren't necessarily firmware events.

The selected G17X address-conversion method preserves the numeric address. That doesn't mean the GPU and firmware share the same translation contexts or permissions.

## Completion queues and stamps

Hardware completion uses four separate queues with 64-byte entries. Each queue has GPU and firmware mappings of the same backing allocation. Each allocation size is rounded up to 256 bytes. The following table shows each step.

| Boundary | Behavior |
| --- | --- |
| Queue descriptor | Contains the GPU address, firmware address, entry count, 64-byte stride, hardware selector, and software read cursor |
| 3D submission | Copies the firmware-mapped command-record reference and channel context into kick-entry offsets `0x10` and `0x18`. Executes `DMB ISH` before publishing the cursor |
| Queue configuration | Programs the GPU address, entry count, and enable bit into the selected hardware register. Initializes the software read cursor to zero |
| Completion consumption | Reads the available count from the selected hardware register, invalidates the cache, and reads entries through the firmware mapping. Advances the cursor modulo the entry count and reports the processed count |

The completion handler reads a command-record reference at entry offset `0x30`, clears its low bit, and reads a context reference at offset `0x38`. How the submitted kick-entry fields turn into these completion fields isn't specified here.

### How a compute stamp is written

The normal compute path encodes a 32-byte completion record with destination addresses, a value, and a stamp index. The CPU's current-stamp table and the firmware destination are different mappings of the same backing resource, at byte offset `4 * stampIndex`.

Firmware consumes the queued record, writes the value, and then publishes the stamp-index notification. This describes normal completion. Fault, forced-completion, and recovery paths work differently.

## Firmware logs

Each log request has its own effect, as the following table shows. Size and copy select the stored log segment or a slice that matches a UUID, not an arbitrary firmware address.

| OSLog request | Effect |
| --- | --- |
| Size | Copies the selected log length to the host caller |
| Copy | Maps the selected log backing read-only and copies its bytes to the host caller |
| Release | Advances release accounting and can free the stored log backing |
| Notify | Sends an endpoint message to firmware |

## Keep the number spaces apart

Firmware-ring event types, control-command numbers, power-work callback indices, and register-region identifiers are separate namespaces. The same number means something different in each one.

## See also

- [Understanding faults and recovery](faults-recovery.md): what happens after a restart or channel error
- [Understanding command and private memory](command-memory.md): the pool behind the threshold event
- [Submission and scheduling](scheduler.md): the public rules for completion and dependencies
