# Understanding faults and recovery

Learn how the driver detects a GPU fault or hang, recovers, and reports the error to your app.

## Overview

When work times out or faults, the driver and firmware coordinate a stop, record the command's error status, and resume.

In your app, always check the completion status before you use the results. During recovery, software can advance completion values without the GPU having run the command, so progress alone doesn't mean success.

This page describes the interrupts, the recovery handshake, the progress watchdog, and the error reports in build 26A434. These are implementation behaviors. Rely on command-buffer completion status and the public error domains.

## Interpret completion errors

Completion status travels separately from the notification that delivers it. The examined path carries the command's error status through a block fence and a 40-byte userspace notification. It selects an error domain when it creates the error object.

The same internal status can produce different errors in the two public domains. The following table shows selected classifications in build 26A434 for the [command-buffer](https://developer.apple.com/documentation/metal/mtlcommandbuffererror-swift.struct/code) and [Metal 4 queue](https://developer.apple.com/documentation/metal/mtl4commandqueueerror-swift.struct/code) error domains.

| Command-buffer error classification | Metal 4 queue error classification |
| --- | --- |
| Timeout | Timeout |
| Access revoked | Access revoked |
| Not permitted | Not permitted |
| Out of memory | Out of memory |
| Page fault | Not permitted |
| Invalid resource | Not permitted |
| Memoryless-resource error | Not permitted |

> **Important:** Always read the error code together with its error domain. This table describes selected cases in one build. It isn't a complete conversion between the public enumerations.

## Channel errors

A channel-error event carries separate reason and data-master fields, followed by a stamp index and value that identify the affected work. The following table shows selected conditions that make the GFX firmware report one in build 26A434.

| Internal reason | Reporting condition |
| --- | --- |
| 0, memory-failure report | A nonzero shared count and an enabled per-command reporting flag |
| 1, command-kill report | A per-command kill marker is set when completion is processed |
| 2, timeout report | A watched value is below its target, and command or per-stamp state requests a failure report |

In the ordinary polling path, an unmet wait stays pending and is retried. A timeout report completes that software wait and lets the queue advance. These reports combine command and shared-state checks. Their fields are different from the [MMU fault-register encoding](memory-translation.md#decode-a-fault).

## Progress watchdog

While it's armed, the host watchdog combines a configured deadline, the submitted completion stamps, and a shared firmware progress value. The following table shows what it does.

| Watchdog condition | Action |
| --- | --- |
| Deadline has not arrived | Reschedule the check at the existing deadline |
| Deadline expired; the sleep-state flag is set or every submitted stamp satisfies its completion comparison | Disarm the timer |
| Deadline expired; the sleep-state flag is clear, work remains, and the progress value changed | Update the snapshot and schedule a new deadline |
| Deadline expired; the sleep-state flag is clear, work remains, and the progress value is unchanged | Disarm the timer and request scheduler recovery |

The progress value can change after firmware register checks or state transitions. It doesn't identify a completed command, and a change alone doesn't mean that work ran successfully.

## Recovery protocol

Recovery keeps fault reporting, firmware coordination, and software completion separate. The following table shows each step.

| Boundary | Behavior | Limit |
| --- | --- | --- |
| Recovery event 4 | Checks the packet's recovery counter, snapshots firmware state, and signals a scheduler hardware error | A stale packet is rejected. The event isn't a successful command completion |
| Scheduler error request | Records a request-type bit per stamp index and schedules handling | Repeated requests with the same bit are detected, not queued again |
| Firmware stop for inspection | Sends the current counter, waits for a firmware recovery count equal to that counter plus one, and checks stopped state | The wait is bounded, and failure can panic |
| Recovery command records | Processes an active prefix of at most 256 eight-byte records, using stamp index and value to identify submissions | The first inactive record ends the scan |
| Pre-recovery stop | Firmware publishes shared state 1, increments its recovery count, and waits for state 2 | Stopped-state publication and the counter handshake are separate fields |
| Pre-recovery resume | Host requires state 1, then publishes state 2 between memory barriers | Lets the firmware recovery phase proceed |
| Post-recovery stop | Firmware publishes state 3 and waits for state 0. The host polls for state 3 | The host polling loop has no local timeout. A wider watchdog policy isn't specified here |
| Post-recovery resume | Host requires state 3, then publishes state 0 between memory barriers | Resuming doesn't mean that failed work ran successfully |
| Forced stamp completion | Software can advance the primary and mirror stamp arrays and wake waiters | Stamp progress alone can't tell you that the GPU executed the command |

Before and after the recovery phase, firmware and host take turns through one shared state value:

![The recovery handshake. Firmware publishes state 1 and waits. The host publishes state 2, and the firmware recovery phase runs. Firmware publishes state 3 and waits. The host publishes state 0, and work resumes.](images/recovery-handshake.svg)

Restart processing increments the counter that rejects stale recovery packets. Recovery also records the command error status, which is why you must check completion errors before you treat results as valid.

### Queue cleanup

Request-queue cleanup is conditional. The selected recovery path snapshots target cursors for twelve queues, arranged in four groups of three, with 24-byte records. It requests cache cleaning and invalidation over queued ranges and processes the records that match each queue's expected type. Each read-cursor loop compares against its captured target and advances modulo 256.

The channel processor on this path selects its command target from the current channel header. It can stop before it handles all nested commands and keep pending state per channel. So progress of the outer request queue doesn't mean that all nested commands are complete.

### Messages between the coprocessors

The recovery phase also uses a separate channel between the GFX and GFX1 processors, with a 16-bit selector in message bits 44–59. The following table shows the messages.

| Selector | Receiver dispatch | Operation |
| --- | --- | --- |
| 11 | GFX1 work bit 34, callback argument 34 | Runs a recovery path containing zero performance-state requests, restoration inputs, and register initialization |
| 7 | GFX1 work bit 15, callback argument `0x8000` | Requeues deferred work, clears deferred storage, and clears the recovery flag |
| 29, payload 2 | GFX wait notification | Both handlers send this notification after their processing |

These notifications acknowledge that a handler made progress. Configuration gates can bypass the zero-state request, and the calling recovery handler doesn't test its return value. So the notification doesn't tell you that a complete hardware power cycle occurred.

The selected receive path offers payloads for valid ports to their registered callbacks. A nonzero return consumes the payload. With no callback, or a zero return, the path tries to add the eight-byte payload to a software queue.

Each queue slot has a ready byte followed by the payload. On a successful transfer, the producer copies the payload, executes `DMB ISH`, and sets the ready byte. The consumer copies the payload, executes `DMB ISH`, and clears that byte. This queue is separate from the firmware event ring and from GPU completion.

## Interrupt delivery

Software interrupt indices and firmware-ring event types use separate namespaces. At startup, the driver creates filtered event sources for enabled provider-relative indices, attaches them to a work loop, and enables them. Successful provider registration preserves the configured index, and the deferred AGX action reads it from the event source.

The following table shows how an event source delivers an interrupt.

| Event-source boundary | Behavior |
| --- | --- |
| Filter callback | A true result signals deferred work. A false result doesn't |
| Source signaling | Increments the 32-bit producer count and signals the work loop |
| Deferred delivery | Calls the action for a nonzero 32-bit producer-minus-consumer count, then advances the consumer count to the captured producer count |
| Auto-disable mode | On a true filter result, disables the provider interrupt before signaling. After delivery, re-enables it unless the source was explicitly disabled |

The deferred action's count argument is separate from the configured interrupt index, and provider-relative indices don't tell you the physical interrupt vectors. The following table shows the software indices that the selected build 26A434 host dispatcher uses.

| Interrupt index | Selected action |
| --- | --- |
| 0 | Configuration-dependent device hook, then processes the firmware rings |
| 1–3 | Process power-controller status, subject to its power guard |
| 4 | Process the firmware rings |
| 6 | Acknowledge an ID-clear completion and reset the corresponding ID bookkeeping |
| 7 | Decode the address-protection status and terminate through a kernel panic |

Other indices enter the debugger. The selected GPU interrupt hook and the hook called before ring processing do nothing. An ID-clear acknowledgment doesn't mean that a shader completed or that physical pages were reclaimed.

The power-controller callback reads logical register `0xe01014` only when its power guard permits access. A zero value ends handling. A nonzero value is written back to the same register, followed by a readback. This register operation is separate from firmware events and doesn't write completion stamps.

## See also

- [Understanding the firmware interface](firmware-interface.md): the event types that start recovery
- [Understanding memory translation](memory-translation.md): how the driver decodes a page fault
- [Submission and scheduling](scheduler.md): completion and dependency rules for your app
